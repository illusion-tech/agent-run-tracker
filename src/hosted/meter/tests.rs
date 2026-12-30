use super::*;
use agent_run_tracker::{
    config::ActiveRun, identity::PublicAnchor, layout::repos_dir, run_id::generate_run_id,
    schema::RunRole,
};
use std::fs;

fn reading(run: &str, primary: Primary) -> EventEnvelope {
    let scope = Scope::root("engine", "thread", primary);
    let fields = [Some(300), None, None, None, Some(100), None];
    let reading = match primary {
        Primary::Cli => Reading::Exec {
            execution: ExecutionDigest::derive(CODEX_CLI, "exec")
                .as_str()
                .to_owned(),
            turns: vec![Turn { ordinal: 1, fields }],
        },
        Primary::Native => Reading::Rollout {
            requests: vec![Request {
                ordinal: 1,
                response: PublicAnchor::derive("fixture", "response"),
                fields,
                remote_compaction: false,
            }],
        },
    };
    ExecutionFact::CodexMeter(Box::new(Fact {
        launch: scope.launch("launch"),
        scope,
        reading,
    }))
    .event(run, 2)
}

fn competing_writer(winner: Primary, loser: Primary) {
    let root = std::env::temp_dir().join(generate_run_id().unwrap());
    let repos = repos_dir(&root);
    let runs = repos.join("test/runs/2026-12");
    fs::create_dir_all(&runs).unwrap();
    let other = ActiveRun {
        run_id: generate_run_id().unwrap(),
        role: RunRole::Implementation,
        harness_id: meter::HARNESS.into(),
        harness_version: meter::VERSION.into(),
        declared_root_runtime: None,
        started_at_ms: 1,
        year_month: "2026-12".into(),
        repo: "test".into(),
        data_repo: root.clone(),
    };
    let file = runs.join(format!("{}.jsonl", other.run_id));
    let start = serde_json::to_string(&crate::opening(&other, &[], None, None)[0]).unwrap();
    let record = serde_json::to_string(&reading(&other.run_id, winner)).unwrap();
    let commit = || fs::write(&file, format!("{start}\n{record}\n")).unwrap();
    let run = generate_run_id().unwrap();
    let events = [reading(&run, loser)];
    let owners = HashSet::from([run.clone()]);

    // Only the first ordering makes the ledger reject the reading. The
    // ownership check must see the competing claim in both orderings.
    for visible in [true, false] {
        fs::write(&file, format!("{start}\n")).unwrap();
        let mut ledger = Ledger::default();
        ledger
            .insert(&run, meter::fact(&events[0]).unwrap())
            .unwrap();
        execution::check_other_claims(&root, &run, events.iter()).unwrap();
        let result = check_context(&root, &run, &events, || {
            if visible {
                commit();
            }
            let context = meter::add_context(&mut ledger, &repos, &owners);
            assert_eq!(context.is_err(), visible);
            if !visible {
                commit();
            }
            context
        });
        assert!(
            matches!(result, Err(Reason::Claim)),
            "visible={visible}: {result:?}"
        );
    }
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn cli_wins_as_native_context_loads() {
    competing_writer(Primary::Cli, Primary::Native);
}

#[test]
fn native_wins_as_cli_context_loads() {
    competing_writer(Primary::Native, Primary::Cli);
}
