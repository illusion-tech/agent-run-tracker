//! Exhaustive reference for §3.2, separate from source measurements.
//! Current adapters leave Run-level API duration absent.
use super::{ApiReading, Row, RunNode, RunUsage, Scope, cover};
use std::collections::{HashMap, HashSet};

type Reading = (usize, u64); // anchor, milliseconds
type Choice = [Reading; 2]; // parent's tree reading or its child's reading

// For every legal choice, count distinct (stream, millisecond) pairs.
// A reading of n guarantees milliseconds 0..n of its stream. This small
// reference neither folds subtrees nor ranks or discards partial choices.
fn exhaustive(fixed: &[Reading], choices: &[Choice]) -> u64 {
    (0..1usize << choices.len())
        .map(|bits| {
            let selected = choices
                .iter()
                .enumerate()
                .map(|(i, pair)| pair[(bits >> i) & 1]);
            fixed
                .iter()
                .copied()
                .chain(selected)
                .flat_map(|(stream, ms)| (0..ms).map(move |tick| (stream, tick)))
                .collect::<HashSet<_>>()
                .len() as u64
        })
        .max()
        .unwrap()
}

// A root has the fixed readings. Each child has one tree reading and
// one leaf below it. Only this side of the comparison calls production code.
fn report(
    fixed: &[Reading],
    choices: &[Choice],
    unplaced: Option<u64>,
) -> (Option<u64>, Option<u64>, bool) {
    let ids: Vec<_> = (0..=2 * choices.len()).map(|n| format!("r{n}")).collect();
    let mut nodes = Vec::new();
    let mut usage: HashMap<&str, RunUsage> = HashMap::new();
    for (i, id) in ids.iter().enumerate() {
        let parent = match i {
            0 => None,
            _ if i % 2 == 1 => Some(ids[0].as_str()),
            _ => Some(ids[i - 1].as_str()),
        };
        nodes.push(RunNode {
            run_id: id,
            parent_run_id: parent,
            missing_usage: false,
        });
        let readings = if i == 0 {
            fixed
        } else {
            std::slice::from_ref(&choices[(i - 1) / 2][(i - 1) % 2])
        };
        let anchored = readings.iter().map(|&(s, ms)| (Some(s), ms));
        let extra = unplaced.filter(|_| i == 0).map(|ms| (None, ms));
        for (j, (stream, ms)) in anchored.chain(extra).enumerate() {
            usage.entry(id).or_default().push(Row {
                scope: if i % 2 == 1 {
                    Scope::Subtree
                } else {
                    Scope::Direct
                },
                usage: None,
                cost: None,
                cost_share: None,
                api: Some(ApiReading {
                    stream: stream.map(|id| format!("s{id}")),
                    unit: format!("{id}-{j}"),
                    ms,
                }),
            });
        }
    }
    let result = cover(&nodes, &usage);
    (
        result.api.map(|a| a.lo),
        result.api.and_then(|a| a.exact),
        result
            .warnings
            .iter()
            .any(|w| w.starts_with("coverage_choice_truncated:")),
    )
}

#[test]
fn api_duration_matches_all_small_choices() {
    assert_eq!(report(&[], &[], None), (None, None, false));
    assert_eq!(report(&[(0, 0)], &[], None), (Some(0), Some(0), false));
    assert_eq!(
        report(&[(0, 2), (1, 3)], &[], None),
        (Some(5), Some(5), false)
    );
    assert_eq!(report(&[(0, 2), (0, 3)], &[], None), (Some(3), None, false));

    // Four readings, each with two possible anchors and two durations.
    for bits in 0..256usize {
        let reading = |i: usize| {
            (
                (bits >> (2 * i)) & 1,
                1 + ((bits >> (2 * i + 1)) & 1) as u64,
            )
        };
        let choices = [[reading(0), reading(1)], [reading(2), reading(3)]];
        let expected = exhaustive(&[], &choices);
        assert_eq!(
            report(&[], &choices, None),
            (Some(expected), None, false),
            "{choices:?}"
        );
    }
}

#[test]
fn a_reading_without_an_anchor_still_belongs_to_one_stream() {
    // An extra run_self reading can join either of the two streams
    // or belong to a third one. It cannot be split over both.
    let fixed = [(0, 1), (1, 1)];
    for ms in [1, 2] {
        let bound = (0..=2)
            .map(|anchor| exhaustive(&[fixed[0], fixed[1], (anchor, ms)], &[]))
            .min()
            .unwrap();
        let (observed, exact, truncated) = report(&fixed, &[], Some(ms));
        assert_eq!((exact, truncated), (None, false));
        let actual = observed.unwrap();
        eprintln!("Unanchored {ms} ms, full {bound}, observed {actual}, truncated {truncated}");
        assert!((2..=bound).contains(&actual));
    }
}

#[test]
fn a_truncation_warning_does_not_measure_the_loss() {
    // The root repeats each parent's anchor. Selecting a leaf gains a
    // distinct 1 ms. The best choice before seeing the root need not be
    // the best afterwards. Eight pairs give 256 choices, nine give 512.
    for (pairs, root_ms, expected, cut, max_loss) in [
        (8, 2, 24, false, 0),
        (9, 1, 18, true, 0),
        (9, 2, 27, true, 5),
    ] {
        let fixed: Vec<_> = (0..pairs).map(|i| (i, root_ms)).collect();
        let choices: Vec<_> = (0..pairs).map(|i| [(i, 2), (pairs + i, 1)]).collect();
        let bound = exhaustive(&fixed, &choices);
        assert_eq!(bound, expected);
        let (observed, exact, truncated) = report(&fixed, &choices, None);
        assert_eq!((truncated, exact), (cut, None));
        let actual = observed.unwrap();
        let loss = bound
            .checked_sub(actual)
            .expect("overstated API lower bound");
        eprintln!(
            "{pairs} pairs, root {root_ms} ms, full {bound}, observed {actual}, truncated {truncated}, loss {loss} ms"
        );
        assert!(loss <= max_loss);
    }
}
