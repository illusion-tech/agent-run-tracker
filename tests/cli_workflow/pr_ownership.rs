use std::fs;

use serde_json::{Value, json};

use super::{SYNC_PR, command_in, init_git, json_in, temp_dir};

#[test]
fn backfill_requires_the_original_pr_identity() {
    let root = temp_dir("pr-identity");
    init_git(&root);
    let mut sync = SYNC_PR.to_vec();
    sync.push("13");
    let result = json_in(&root, "core", &sync);
    let file = root.join(result["path"].as_str().unwrap());
    let original = fs::read(&file).unwrap();
    let record: Value = serde_json::from_slice(&original).unwrap();
    sync.extend(["--rework-rounds", "2"]);
    for (key, value, expected) in [
        ("repo", json!("mobile"), "mobile"),
        ("pr_number", json!(14), "14"),
        ("repo", Value::Null, "repo"),
    ] {
        let mut changed = record.clone();
        changed[key] = value;
        let bytes = serde_json::to_vec(&changed).unwrap();
        fs::write(&file, &bytes).unwrap();
        let out = command_in(&root, "core", &sync);
        assert_eq!(out.status.code(), Some(1), "{out:?}");
        let err = String::from_utf8_lossy(&out.stderr);
        assert!(
            err.contains("pr-13.json") && err.contains(expected),
            "{err}"
        );
        assert_eq!(fs::read(&file).unwrap(), bytes);
    }
    fs::write(&file, b"{").unwrap();
    assert!(!command_in(&root, "core", &sync).status.success());
    assert_eq!(fs::read(&file).unwrap(), b"{");
    fs::write(&file, original).unwrap();
    assert_eq!(json_in(&root, "core", &sync)["review_rework_rounds"], 2);
    fs::remove_dir_all(root).unwrap();
}

#[cfg(unix)]
#[test]
fn shared_pr_buckets_refuse_both_writers_even_when_one_has_the_original_identity() {
    use std::os::unix::fs::symlink;

    // 普通、分类归档、repos 整体重定向时，都可能出现一个或两个分桶链接。
    for (archived, moved_root) in [(false, false), (true, false), (false, true)] {
        for linked in [false, true] {
            let root = temp_dir("shared-pr-bucket");
            init_git(&root);
            let repos = root.join("data/v1/repos");
            if moved_root {
                fs::create_dir_all(repos.parent().unwrap()).unwrap();
                fs::create_dir_all(root.join("archive/keys")).unwrap();
                symlink("../../archive/keys", &repos).unwrap();
            }
            let keys = ["org/core", "mobile"];
            for key in keys {
                let prs = repos.join(key).join("prs");
                if archived {
                    let target = root.join("archive").join(key);
                    fs::create_dir_all(&target).unwrap();
                    fs::create_dir_all(prs.parent().unwrap()).unwrap();
                    symlink(target, prs).unwrap();
                } else {
                    fs::create_dir_all(prs).unwrap();
                }
            }
            let [core, mobile] = keys.map(|key| repos.join(key).join("prs/0000-0999"));
            if linked {
                let target = root.join("archive/bucket");
                fs::create_dir_all(&target).unwrap();
                symlink(target, &core).unwrap();
            }
            let mut sync = SYNC_PR.to_vec();
            sync.push("13");
            json_in(&root, keys[0], &sync);
            if archived && linked {
                symlink(root.join("archive/bucket"), &mobile).unwrap();
            } else {
                symlink(&core, &mobile).unwrap();
            }
            let file = core.join("pr-13.json");
            let original = fs::read(&file).unwrap();
            let mut resync = sync.clone();
            resync.extend(["--rework-rounds", "2"]);
            let conflict = |err: &str| {
                for path in ["org/core/prs", "mobile/prs", "0000-0999"] {
                    assert!(err.contains(path), "{err}");
                }
            };
            for key in keys {
                let out = command_in(&root, key, &resync);
                assert_eq!(out.status.code(), Some(1), "{out:?}");
                conflict(&String::from_utf8_lossy(&out.stderr));
                assert_eq!(fs::read(&file).unwrap(), original);
                assert_eq!(fs::read(mobile.join("pr-13.json")).unwrap(), original);
            }
            fs::remove_file(&file).unwrap();
            for key in keys {
                let out = command_in(&root, key, &sync);
                assert_eq!(out.status.code(), Some(1), "{out:?}");
                conflict(&String::from_utf8_lossy(&out.stderr));
                assert!(!file.exists());
            }
            let validation = command_in(&root, keys[0], &["--json", "validate"]);
            assert_eq!(validation.status.code(), Some(2), "{validation:?}");
            conflict(&String::from_utf8_lossy(&validation.stdout));

            // 分开目标后恢复写入，不能把仍指向独占归档的分桶链接拆掉。
            fs::write(&file, &original).unwrap();
            fs::remove_file(&mobile).unwrap();
            json_in(&root, keys[1], &resync);
            assert_eq!(fs::read(&file).unwrap(), original);
            json_in(&root, keys[0], &sync);
            assert_eq!(core.is_symlink(), linked);
            assert_eq!(
                json_in(&root, keys[0], &["--json", "validate"])["files_checked"],
                2
            );
            for (key, unknown) in [(keys[0], 1), (keys[1], 0)] {
                let summary = json_in(&root, key, &["--json", "report", "summary"]);
                assert_eq!(summary["pr_rework"]["unknown_prs"], unknown);
            }
            fs::remove_dir_all(root).unwrap();
        }
    }
}
