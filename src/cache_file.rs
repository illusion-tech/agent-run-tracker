//! Ownership of the local SQLite caches.
//!
//! A cache is derived from the Run files, so a damaged cache may be removed
//! and rebuilt. Only a file that ART itself created may be removed: each
//! cache kind writes its own SQLite `application_id`, and recovery reads it
//! from the raw file header, which stays readable when other pages are
//! damaged. Any other file, such as a Run file passed by mistake, keeps its
//! bytes and the caller gets an error.

use std::fs::{self, File};
use std::io::{ErrorKind, Read};
use std::path::{Path, PathBuf};

use rusqlite::Connection;

/// `application_id` of the projection cache (`ARTP`).
pub(crate) const PROJECTION: i32 = 0x4152_5450;
/// `application_id` of the data repository catalog (`ARTC`).
pub(crate) const CATALOG: i32 = 0x4152_5443;

const MAGIC: &[u8; 16] = b"SQLite format 3\0";
/// Offset of the big-endian `application_id` in the database header.
const APPLICATION_ID_OFFSET: usize = 68;

/// What the file at a cache path is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Header {
    /// No file, or an empty one: a new cache.
    Absent,
    /// A SQLite database that ART created as this cache kind.
    Owned,
    /// A SQLite database without an application ID, as written by earlier
    /// ART versions or another program.
    Unmarked,
    /// Anything else.
    Foreign,
}

/// Read the header of the file at `path`.
///
/// # Errors
/// Fails when the file exists but cannot be read.
pub(crate) fn header(path: &Path, id: i32) -> std::io::Result<Header> {
    let mut file = match File::open(path) {
        Ok(file) => file,
        Err(err) if err.kind() == ErrorKind::NotFound => return Ok(Header::Absent),
        Err(err) => return Err(err),
    };
    let mut bytes = Vec::with_capacity(APPLICATION_ID_OFFSET + 4);
    file.by_ref()
        .take((APPLICATION_ID_OFFSET + 4) as u64)
        .read_to_end(&mut bytes)?;
    if bytes.is_empty() {
        return Ok(Header::Absent);
    }
    if bytes.len() < APPLICATION_ID_OFFSET + 4 || !bytes.starts_with(MAGIC) {
        return Ok(Header::Foreign);
    }
    let found = i32::from_be_bytes(
        bytes[APPLICATION_ID_OFFSET..APPLICATION_ID_OFFSET + 4]
            .try_into()
            .unwrap_or_default(),
    );
    Ok(match found {
        _ if found == id => Header::Owned,
        0 => Header::Unmarked,
        _ => Header::Foreign,
    })
}

/// Remove a damaged cache that ART created, with its journal files.
///
/// # Errors
/// Refuses any file that ART did not create as this cache kind; its bytes
/// stay unchanged.
pub(crate) fn remove_damaged(path: &Path, id: i32, cause: &str) -> Result<(), String> {
    match header(path, id) {
        Ok(Header::Owned | Header::Absent) => {}
        Ok(_) => {
            return Err(format!(
                "{} 不是 ART 创建的缓存，未作改动（{cause}）",
                path.display()
            ));
        }
        Err(err) => return Err(format!("读取 {} 失败: {err}", path.display())),
    }
    for suffix in ["", "-journal", "-wal", "-shm"] {
        let mut file = path.as_os_str().to_owned();
        file.push(suffix);
        match fs::remove_file(PathBuf::from(file)) {
            Ok(()) => {}
            Err(err) if err.kind() == ErrorKind::NotFound => {}
            Err(err) => return Err(format!("移除损坏的缓存 {} 失败: {err}", path.display())),
        }
    }
    Ok(())
}

/// Mark a new or reset cache as this cache kind.
pub(crate) fn mark(conn: &Connection, id: i32) -> rusqlite::Result<()> {
    conn.pragma_update(None, "application_id", id)
}

/// The schemas of the caches of one kind that ART created before it marked
/// them (`crate::cache_layouts`).
pub(crate) struct Earlier {
    /// The table names of each complete layout.
    pub table_sets: &'static [&'static [&'static str]],
    /// Every CREATE statement of those layouts, normalized.
    pub schema: &'static [&'static str],
}

/// A CREATE statement with comments removed and whitespace collapsed.
fn normalize(sql: &str) -> String {
    sql.lines()
        .map(|line| line.split_once("--").map_or(line, |(code, _)| code))
        .flat_map(str::split_whitespace)
        .collect::<Vec<_>>()
        .join(" ")
}

/// Whether an unmarked database is a cache that ART created before it
/// marked its caches: every schema object is one that ART created for this
/// kind, statement for statement, so types, keys, constraints and generated
/// columns all match; and its tables include every table of at least one
/// complete layout. Earlier versions created missing tables beside old
/// ones, so the tables of several layouts may be mixed.
fn is_earlier(conn: &Connection, earlier: &Earlier) -> rusqlite::Result<bool> {
    let objects: Vec<(String, String, Option<String>)> = conn
        // SQLite reserves the names that start with `sqlite_`, in any case,
        // for its own objects; LIKE would read `_` as any character.
        .prepare(
            "SELECT type, name, sql FROM sqlite_master WHERE lower(substr(name, 1, 7)) <> 'sqlite_'",
        )?
        .query_map([], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))?
        .collect::<Result<_, _>>()?;
    if objects.is_empty() {
        return Ok(false);
    }
    let known = objects.iter().all(|(_, _, sql)| {
        sql.as_deref()
            .is_some_and(|sql| earlier.schema.contains(&normalize(sql).as_str()))
    });
    let tables: Vec<&str> = objects
        .iter()
        .filter(|(kind, _, _)| kind == "table")
        .map(|(_, name, _)| name.as_str())
        .collect();
    let complete = earlier
        .table_sets
        .iter()
        .any(|set| set.iter().all(|table| tables.contains(table)));
    Ok(known && complete)
}

/// Who a readable database at a cache path belongs to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Ownership {
    /// ART created it as this cache kind.
    Ours,
    /// It holds no schema at all.
    Empty,
    /// ART created it before it marked its caches.
    Earlier,
    /// Anything else: it must not be changed.
    Foreign,
}

impl Ownership {
    /// Whether ART may reset the database as this cache kind.
    pub(crate) fn may_reset(self) -> bool {
        self != Self::Foreign
    }
}

/// Decide who a database belongs to, before anything writes to it.
pub(crate) fn ownership(
    conn: &Connection,
    id: i32,
    earlier: &Earlier,
) -> rusqlite::Result<Ownership> {
    let found: i32 = conn.query_row("PRAGMA application_id", [], |row| row.get(0))?;
    if found == id {
        return Ok(Ownership::Ours);
    }
    if found != 0 {
        return Ok(Ownership::Foreign);
    }
    let objects: i64 =
        conn.query_row("SELECT count(*) FROM sqlite_master", [], |row| row.get(0))?;
    Ok(if objects == 0 {
        Ownership::Empty
    } else if is_earlier(conn, earlier)? {
        Ownership::Earlier
    } else {
        Ownership::Foreign
    })
}

/// Remove a cache file that an earlier ART version used, before it marked
/// its caches, and no version uses now. Anything else at the path keeps its
/// bytes.
pub(crate) fn remove_retired(path: &Path, earlier: &Earlier) {
    if header(path, CATALOG).ok() != Some(Header::Unmarked) {
        return;
    }
    let retired = Connection::open_with_flags(path, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)
        .and_then(|conn| is_earlier(&conn, earlier))
        .unwrap_or(false);
    if retired {
        for suffix in ["", "-journal", "-wal", "-shm"] {
            let mut file = path.as_os_str().to_owned();
            file.push(suffix);
            let _ = fs::remove_file(PathBuf::from(file));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cache_layouts;

    fn temp(label: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("art-cache-{label}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    /// A database with the statements of one earlier layout.
    fn earlier_database(earlier: &Earlier, set: &[&str]) -> Connection {
        let conn = Connection::open_in_memory().unwrap();
        for table in set {
            let statement = earlier
                .schema
                .iter()
                .find(|sql| sql.starts_with(&format!("CREATE TABLE {table} (")))
                .unwrap();
            conn.execute_batch(statement).unwrap();
        }
        conn
    }

    #[test]
    fn earlier_layouts_are_recognized_statement_for_statement() {
        for earlier in [&cache_layouts::PROJECTION, &cache_layouts::CATALOG] {
            for set in earlier.table_sets {
                let conn = earlier_database(earlier, set);
                assert_eq!(
                    ownership(&conn, PROJECTION, earlier).unwrap(),
                    Ownership::Earlier
                );
            }
        }
        let set = cache_layouts::PROJECTION.table_sets[0];
        // A missing table, an extra object or a changed column is foreign.
        let partial = earlier_database(&cache_layouts::PROJECTION, &set[1..]);
        let extra = earlier_database(&cache_layouts::PROJECTION, set);
        extra
            .execute_batch("CREATE INDEX notes ON runs (run_id);")
            .unwrap();
        let generated = Connection::open_in_memory().unwrap();
        generated
            .execute_batch(
                "CREATE TABLE ingested_events (ingest_event_id INTEGER NOT NULL,
                 label TEXT GENERATED ALWAYS AS ('x' || ingest_event_id) STORED);",
            )
            .unwrap();
        for conn in [partial, extra, generated] {
            assert_eq!(
                ownership(&conn, PROJECTION, &cache_layouts::PROJECTION).unwrap(),
                Ownership::Foreign
            );
        }
    }

    #[test]
    fn only_a_retired_layout_is_removed() {
        let dir = temp("retired");
        let retired = dir.join("retired.sqlite");
        let conn = Connection::open(&retired).unwrap();
        for sql in cache_layouts::OWNERSHIP.schema {
            conn.execute_batch(sql).unwrap();
        }
        drop(conn);
        // With a table of the user's own, whose name only looks internal,
        // it is not ART's: every byte stays.
        let extended = dir.join("extended.sqlite");
        fs::copy(&retired, &extended).unwrap();
        Connection::open(&extended)
            .unwrap()
            .execute_batch(
                "CREATE TABLE sqliteAudit (note); INSERT INTO sqliteAudit VALUES ('keep');",
            )
            .unwrap();
        let before = fs::read(&extended).unwrap();
        remove_retired(&extended, &cache_layouts::OWNERSHIP);
        assert_eq!(fs::read(&extended).unwrap(), before);
        remove_retired(&retired, &cache_layouts::OWNERSHIP);
        assert!(!retired.exists());
        let other = dir.join("other.sqlite");
        Connection::open(&other)
            .unwrap()
            .execute_batch("CREATE TABLE claims (key, path);")
            .unwrap();
        remove_retired(&other, &cache_layouts::OWNERSHIP);
        assert!(other.exists());
        let text = dir.join("text.sqlite");
        fs::write(&text, "not a database").unwrap();
        remove_retired(&text, &cache_layouts::OWNERSHIP);
        assert!(text.exists());
        let _ = fs::remove_dir_all(&dir);
    }
}
