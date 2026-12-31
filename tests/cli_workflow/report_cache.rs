//! Reports without a chosen cache keep one in the local state of the data
//! repository, and never depend on it.
use super::{IMPL, REVIEW, TASK, output, put, sample, sample_repo};
use serde_json::Value;
use std::{
    fs,
    path::{Path, PathBuf},
    thread::sleep,
    time::Duration,
};

/// What changed before this is settled, with the real threshold.
const SETTLED: Duration = Duration::from_millis(2100);

fn projections(d: &Path) -> Vec<PathBuf> {
    let Ok(dir) = fs::read_dir(d.join(".art/projections")) else {
        return Vec::new();
    };
    dir.map(|entry| entry.unwrap().path())
        .filter(|path| path.extension().is_some_and(|ext| ext == "sqlite"))
        .collect()
}

const REPORTS: [&[&str]; 7] = [
    &["--json", "report", "task", TASK],
    &["--json", "report", "runs", TASK, "--run", IMPL],
    &["--json", "report", "summary"],
    &["--json", "report", "doctor"],
    &["--json", "run", "list"],
    &["--json", "report", "breakdown", TASK],
    &["--json", "report", "links", TASK],
];

fn read(d: &Path, db: &[&str]) -> Vec<String> {
    REPORTS
        .iter()
        .map(|args| output(d, &[args, db].concat()))
        .collect()
}

#[test]
fn reports_reuse_a_cache_in_the_local_state() {
    let d = sample_repo();
    fs::create_dir_all(d.join(".art")).unwrap();
    // Nothing is written for a query that asks for memory.
    sleep(SETTLED);
    let memory = read(&d, &["--db", ":memory:"]);
    assert!(projections(&d).is_empty() && !d.join(":memory:").exists());

    assert_eq!(read(&d, &[]), memory);
    let [cache] = &projections(&d)[..] else {
        panic!("one cache for one dataset");
    };
    assert!(d.join(".art/projections/.gitignore").is_file());
    // A change of the cache alone shows that the next query reads it.
    let conn = rusqlite::Connection::open(cache).unwrap();
    conn.execute("DELETE FROM runs WHERE run_id = ?1", [REVIEW])
        .unwrap();
    drop(conn);
    let runs = |raw: &str| serde_json::from_str::<Value>(raw).unwrap()["total_runs"].clone();
    assert_eq!(runs(&memory[2]), 2);
    assert_eq!(runs(&output(&d, REPORTS[2])), 1);

    // A new Run shows at once, before and after it has settled.
    let new = "run_01m9t077rddcfmcdtb0r000001";
    put(&d, new, &sample(REVIEW).replace(REVIEW, new));
    let memory = read(&d, &["--db", ":memory:"]);
    assert_eq!(runs(&memory[2]), 3);
    assert_eq!(read(&d, &[]), memory);
    sleep(SETTLED);
    assert_eq!(read(&d, &[]), memory);
    assert_eq!(read(&d, &[]), memory);

    // A file of someone else in its place keeps its bytes.
    fs::write(cache, "not a cache").unwrap();
    assert_eq!(read(&d, &[]), memory);
    assert_eq!(fs::read(cache).unwrap(), b"not a cache");
}
