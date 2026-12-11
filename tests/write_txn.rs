//! Write transactions and the shared record rules: one writer per data repo,
//! claims checked against what that writer sees, and validate agreeing with
//! the writer.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Barrier};

use agent_run_tracker::identity::claims;
use agent_run_tracker::rules::{ClaimRegistry, RunChecker};
use agent_run_tracker::run_id::encode_run_id;
use agent_run_tracker::schema::{EventEnvelope, EventPayload};
use agent_run_tracker::write::{DataRepo, RunOpen, RunRef, WriteError};

static SEQ: AtomicU64 = AtomicU64::new(0);

fn temp(label: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "art-write-{label}-{}-{}",
        std::process::id(),
        SEQ.fetch_add(1, Ordering::Relaxed)
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    support::declare(&dir, "demo");
    dir
}

fn run(n: u8) -> String {
    encode_run_id(1_800_000_000_000 + u64::from(n), [n; 10]).unwrap()
}

/// The request record of transcript message `M` of session S.
fn delta(run: &str) -> Vec<EventEnvelope> {
    vec![support::message("M", 0, 3, 2).request(run)]
}

fn target(run_id: &str) -> RunRef<'_> {
    RunRef {
        repo: "demo",
        month: "2026-12",
        run_id,
    }
}

#[test]
fn a_thread_cannot_open_a_second_transaction_on_one_data_repo() {
    let root = temp("reentrant");
    let repo = DataRepo::new(&root);
    let (a, b) = (run(1), run(2));
    let first = repo.begin(target(&a), RunOpen::CreateOrAppend).unwrap();
    let Err(err) = repo.begin(target(&b), RunOpen::CreateOrAppend) else {
        panic!("a second transaction on the same thread must fail");
    };
    assert!(matches!(err, WriteError::Runtime(_)), "{err}");
    drop(first);
    repo.begin(target(&b), RunOpen::CreateOrAppend).unwrap();
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn concurrent_writers_see_each_others_claims() {
    let root = temp("claims");
    let barrier = Arc::new(Barrier::new(2));
    let committed = Arc::new(AtomicBool::new(false));
    let (a, b) = (run(1), run(2));

    let first = {
        let (root, barrier, committed, a) =
            (root.clone(), barrier.clone(), committed.clone(), a.clone());
        std::thread::spawn(move || {
            let repo = DataRepo::new(&root);
            let mut txn = repo.begin(target(&a), RunOpen::CreateOrAppend).unwrap();
            txn.stage(&delta(&a)).unwrap();
            barrier.wait();
            // Give the other writer time to block on the data repo lock.
            std::thread::sleep(std::time::Duration::from_millis(200));
            committed.store(true, Ordering::SeqCst);
            drop(txn.commit().unwrap());
        })
    };

    barrier.wait();
    let repo = DataRepo::new(&root);
    let mut txn = repo.begin(target(&b), RunOpen::CreateOrAppend).unwrap();
    assert!(
        committed.load(Ordering::SeqCst),
        "the second writer must wait for the first to commit"
    );
    let err = txn.stage(&delta(&b)).unwrap_err();
    assert!(err.message().contains("record_owned_by_other_run"), "{err}");
    drop(txn);
    first.join().unwrap();
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn one_message_in_two_run_files_is_a_validation_violation() {
    let (a, b) = (run(1), run(2));
    let mut registry = ClaimRegistry::default();
    let (file_a, file_b) = (Path::new("a.jsonl"), Path::new("b.jsonl"));
    for event in delta(&a).iter().chain(&delta(&a)) {
        assert!(registry.insert(&claims(event), file_a).is_empty());
    }
    // A merged worktree brings the record of the same message in another Run.
    let found: Vec<_> = delta(&b)
        .iter()
        .flat_map(|event| registry.insert(&claims(event), file_b))
        .collect();
    assert!(
        found.iter().any(|v| v.code == "record_owned_by_other_run"),
        "{found:?}"
    );
}

#[test]
fn anchor_evidence_must_come_from_the_source_of_its_record() {
    let a = run(1);
    let record = delta(&a).remove(0);
    let mut anchored = record.clone();
    let EventPayload::RequestCompleted { provenance, .. } = &mut anchored.payload else {
        panic!("expected a request");
    };
    provenance.source_anchor = record.source_anchor().map(str::to_owned);
    let mut evidence = record
        .anchor_evidence(&anchored)
        .or_else(|| {
            // A record that already names its anchor still yields evidence
            // for the check below.
            let mut unanchored = record.clone();
            if let EventPayload::RequestCompleted { provenance, .. } = &mut unanchored.payload {
                provenance.source_anchor = None;
            }
            unanchored.anchor_evidence(&anchored)
        })
        .expect("evidence for a record");
    let check = |evidence: &EventEnvelope| {
        let mut checker = RunChecker::new(&a);
        checker.push(1, &record);
        checker.push(2, evidence);
        checker.finish()
    };
    assert!(check(&evidence).is_empty(), "{:?}", check(&evidence));
    let EventPayload::SourceAnchorEvidence { provenance, .. } = &mut evidence.payload else {
        panic!("expected anchor evidence");
    };
    provenance.source = "codex_cli_jsonl".into();
    assert!(
        check(&evidence)
            .iter()
            .any(|(_, v)| v.code == "invalid_anchor_evidence"),
        "{:?}",
        check(&evidence)
    );
}

/// The request record of transcript message `message` of session S.
fn message_record(run: &str, message: &str) -> Vec<EventEnvelope> {
    vec![support::message(message, 0, 3, 2).request(run)]
}

/// Only a declared dataset takes records, with or without a work item.
#[test]
fn an_undeclared_dataset_takes_no_record() {
    let root = temp("undeclared");
    let repo = DataRepo::new(&root);
    let a = run(1);
    let other = RunRef {
        repo: "other",
        month: "2026-12",
        run_id: &a,
    };
    let mut txn = repo.begin(other, RunOpen::CreateOrAppend).unwrap();
    let Err(err) = txn.stage(&[support::started(&a)]) else {
        panic!("an undeclared dataset must refuse the batch");
    };
    assert!(matches!(err, WriteError::Validation(_)), "{err}");
    assert!(err.to_string().contains("(dataset_undeclared)"), "{err}");
    drop(txn);
    assert!(!support::run_file(&root, "other", &a).exists());
    // The declared dataset takes the same record.
    assert_eq!(
        repo.append(target(&a), &[support::started(&a)])
            .unwrap()
            .written,
        1
    );
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn a_failed_commit_can_be_retried_unchanged() {
    let root = temp("retry");
    let repo = DataRepo::new(&root);
    let a = run(1);
    let mut txn = repo.begin(target(&a), RunOpen::Create).unwrap();
    txn.stage(&delta(&a)).unwrap();
    // Another writer outside ART replaces the file the transaction is about
    // to create; the commit must leave it and fail.
    let path = txn.path().to_path_buf();
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(&path, b"").unwrap();
    assert!(txn.commit().is_err());
    std::fs::remove_file(&path).unwrap();
    let mut txn = repo.begin(target(&a), RunOpen::Create).unwrap();
    assert_eq!(txn.stage(&delta(&a)).unwrap().written, 1);
    let report = txn.commit().unwrap().into_report();
    assert!(report.created);
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn a_damaged_catalog_is_rebuilt_and_keeps_claims() {
    let root = temp("damaged");
    let repo = DataRepo::new(&root);
    let (a, b, c) = (run(1), run(2), run(3));
    repo.append(target(&a), &message_record(&a, "MX")).unwrap();
    // Index A's file, then damage a data page of the catalog.
    repo.append(target(&c), &message_record(&c, "MC")).unwrap();
    let catalog = root.join(".art").join("catalog.sqlite");
    let mut bytes = std::fs::read(&catalog).unwrap();
    assert!(bytes.len() > 8192, "the catalog has data pages");
    let header = bytes[..100].to_vec();
    for byte in &mut bytes[4096..8192] {
        *byte = 0xA5;
    }
    bytes[..100].copy_from_slice(&header);
    std::fs::write(&catalog, &bytes).unwrap();
    let run_a = std::fs::read(
        root.join("data/v1/repos/demo/runs/2026-12")
            .join(format!("{a}.jsonl")),
    )
    .unwrap();

    let err = repo
        .append(target(&b), &message_record(&b, "MX"))
        .unwrap_err();
    assert!(err.message().contains("record_owned_by_other_run"), "{err}");
    let report = repo.append(target(&b), &message_record(&b, "MB")).unwrap();
    assert_eq!(report.written, 1);
    assert_eq!(
        std::fs::read(
            root.join("data/v1/repos/demo/runs/2026-12")
                .join(format!("{a}.jsonl"))
        )
        .unwrap(),
        run_a,
        "the Run files are the source of the rebuilt catalog and stay unchanged"
    );
    let _ = std::fs::remove_dir_all(&root);
}

/// `ReplaceFile` keeps the replaced file's creation time; with an equal
/// length and a restored modification time only the file ID tells the
/// versions apart.
#[cfg(windows)]
#[test]
fn a_file_replaced_with_replace_file_releases_its_claims() {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Storage::FileSystem::ReplaceFileW;

    let root = temp("replace");
    let repo = DataRepo::new(&root);
    let (a, b, c) = (run(1), run(2), run(3));
    let report = repo.append(target(&a), &message_record(&a, "MX")).unwrap();
    repo.append(target(&c), &message_record(&c, "MC")).unwrap();

    let original = std::fs::metadata(&report.path).unwrap();
    let mut replacement_text = Vec::new();
    for event in message_record(&a, "MY") {
        serde_json::to_writer(&mut replacement_text, &event).unwrap();
        replacement_text.push(b'\n');
    }
    assert_eq!(replacement_text.len() as u64, original.len());
    let replacement = report.path.with_extension("next");
    std::fs::write(&replacement, &replacement_text).unwrap();
    std::fs::File::options()
        .write(true)
        .open(&replacement)
        .unwrap()
        .set_modified(original.modified().unwrap())
        .unwrap();
    let wide = |path: &Path| -> Vec<u16> {
        path.as_os_str()
            .encode_wide()
            .chain(std::iter::once(0))
            .collect()
    };
    let (replaced, with) = (wide(&report.path), wide(&replacement));
    // SAFETY: both paths are NUL-terminated and live across the call.
    let ok = unsafe {
        ReplaceFileW(
            replaced.as_ptr(),
            with.as_ptr(),
            std::ptr::null(),
            0,
            std::ptr::null(),
            std::ptr::null(),
        )
    };
    assert_ne!(ok, 0, "{}", std::io::Error::last_os_error());
    let now = std::fs::metadata(&report.path).unwrap();
    assert_eq!(now.len(), original.len());
    assert_eq!(now.modified().unwrap(), original.modified().unwrap());

    assert_eq!(
        repo.append(target(&b), &message_record(&b, "MX"))
            .unwrap()
            .written,
        1,
        "the replaced record is no longer claimed"
    );
    let err = repo
        .append(target(&c), &message_record(&c, "MY"))
        .unwrap_err();
    assert!(err.message().contains("record_owned_by_other_run"), "{err}");
    let _ = std::fs::remove_dir_all(&root);
}

mod support;

#[test]
fn a_reader_that_cannot_read_a_file_never_withdraws_its_claims() {
    let root = temp("withdraw");
    support::declare(&root, "demo");
    let repo = DataRepo::new(&root);
    let (a, b, c) = (run(1), run(2), run(3));
    repo.append(target(&a), &message_record(&a, "MX")).unwrap();
    // Another business repository reports a counter, so its report reads the
    // catalog.
    support::append(
        &root,
        "other",
        &c,
        &[support::reading(&c, "r1", 100, 10, 1)],
    )
    .unwrap();
    let mut txn = repo.begin(target(&b), RunOpen::CreateOrAppend).unwrap();
    {
        let hidden = support::Unreadable::new(&support::run_file(&root, "demo", &a));
        if !hidden.effective {
            return;
        }
        let mut db = agent_run_tracker::store::TelemetryDb::open_in_memory().unwrap();
        db.load_repo_dir(&support::repo_dir(&root, "other"))
            .unwrap();
    }
    let err = txn.stage(&message_record(&b, "MX")).unwrap_err();
    assert!(err.message().contains("record_owned_by_other_run"), "{err}");
    drop(txn);
    let report = agent_run_tracker::validate::validate_data_repo(&root).unwrap();
    assert!(report.errors.is_empty(), "{:?}", report.errors);
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn a_reader_never_changes_the_claims_a_writer_checks() {
    // While a writer's transaction is open, a reader sees the file of A
    // caught mid-replacement: half a line, a whole first line, or empty.
    for cut in ["half line", "line end", "empty"] {
        let root = temp("replaced");
        support::declare(&root, "demo");
        let repo = DataRepo::new(&root);
        let (a, b, c) = (run(1), run(2), run(3));
        repo.append(target(&a), &message_record(&a, "M0")).unwrap();
        repo.append(target(&a), &message_record(&a, "MX")).unwrap();
        support::append(
            &root,
            "other",
            &c,
            &[support::reading(&c, "r1", 100, 10, 1)],
        )
        .unwrap();
        let file = support::run_file(&root, "demo", &a);
        let full = std::fs::read(&file).unwrap();
        let first_line = full.iter().position(|&byte| byte == b'\n').unwrap() + 1;
        let shown = match cut {
            "half line" => &full[..full.len() - 10],
            "line end" => &full[..first_line],
            _ => &full[..0],
        };
        let mut txn = repo.begin(target(&b), RunOpen::CreateOrAppend).unwrap();
        std::fs::write(&file, shown).unwrap();
        {
            let mut db = agent_run_tracker::store::TelemetryDb::open_in_memory().unwrap();
            db.load_repo_dir(&support::repo_dir(&root, "other"))
                .unwrap();
        }
        std::fs::write(&file, &full).unwrap();
        let err = txn.stage(&message_record(&b, "MX")).unwrap_err();
        assert!(
            err.message().contains("record_owned_by_other_run"),
            "{cut}: {err}"
        );
        drop(txn);
        let report = agent_run_tracker::validate::validate_data_repo(&root).unwrap();
        assert!(report.errors.is_empty(), "{cut}: {:?}", report.errors);
        let _ = std::fs::remove_dir_all(&root);
    }
}

#[test]
fn a_damaged_claims_index_is_rebuilt_when_a_claim_is_checked() {
    let root = temp("damaged-index");
    let repo = DataRepo::new(&root);
    let (a, b, c) = (run(1), run(2), run(3));
    repo.append(target(&a), &message_record(&a, "MX")).unwrap();
    repo.append(target(&c), &message_record(&c, "MC")).unwrap();
    let catalog = root.join(".art").join("catalog.sqlite");
    let page = support::root_page(&catalog, "sqlite_autoindex_claims_1");
    support::damage_page(&catalog, page);
    let run_a = std::fs::read(support::run_file(&root, "demo", &a)).unwrap();
    for _ in 0..2 {
        let err = repo
            .append(target(&b), &message_record(&b, "MX"))
            .unwrap_err();
        assert!(err.message().contains("record_owned_by_other_run"), "{err}");
    }
    assert_eq!(
        repo.append(target(&b), &message_record(&b, "MB"))
            .unwrap()
            .written,
        1
    );
    assert_eq!(
        std::fs::read(support::run_file(&root, "demo", &a)).unwrap(),
        run_a
    );
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn a_line_the_catalog_cannot_classify_blocks_writes_like_validate() {
    let root = temp("unclassified");
    let repo = DataRepo::new(&root);
    let (a, b) = (run(1), run(2));
    repo.append(target(&a), &message_record(&a, "MX")).unwrap();
    let file = support::run_file(&root, "demo", &a);
    let mut text = std::fs::read_to_string(&file).unwrap();
    text.truncate(text.trim_end().len() - 1);
    text.push('\n');
    std::fs::write(&file, &text).unwrap();
    let err = repo
        .append(target(&b), &message_record(&b, "MB"))
        .unwrap_err();
    assert!(err.message().contains("无法识别"), "{err}");
    assert!(
        !agent_run_tracker::validate::validate_data_repo(&root)
            .unwrap()
            .errors
            .is_empty()
    );
    let _ = std::fs::remove_dir_all(&root);
}
