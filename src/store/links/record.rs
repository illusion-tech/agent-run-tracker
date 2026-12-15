//! The shared file contains claims and stable references, never author-supplied usage.
use super::{Result, digest};
use crate::run_id::validate_run_id;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

/// One GitHub project per dataset. Link IDs are task-local, review IDs are not.
pub(super) type Reviews = BTreeMap<String, (u64, u32)>;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    Repair,
    Retry,
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum Source {
    GithubReview { pr: u64, round: u32, id: String },
    IndependentReview { run: String, id: String },
    LocalRecord { id: String },
    CheckRun { id: String },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum Scope {
    Run {},
    Requests { refs: Vec<String> },
    Unmeasured {},
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Link {
    pub id: String,
    pub kind: Kind,
    pub source: Source,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub previous_run: Option<String>,
    pub run: String,
    pub scope: Scope,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub binding: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Verdict {
    Accepted,
    Rejected,
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Decision {
    pub link_id: String,
    pub result: Verdict,
    pub source: Source,
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Revocation {
    pub link_id: String,
    pub binding: String,
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Record {
    pub schema_version: u32,
    pub repo: String,
    pub task_id: String,
    #[serde(default)]
    pub links: Vec<Link>,
    #[serde(default)]
    pub decisions: Vec<Decision>,
    #[serde(default)]
    pub revocations: Vec<Revocation>,
}

fn valid_id(s: &str) -> bool {
    (1..=19).contains(&s.len()) && !s.starts_with('0') && s.bytes().all(|b| b.is_ascii_digit())
}
fn hash(s: &str) -> bool {
    s.len() == 64
        && s.bytes()
            .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
}

impl Link {
    pub fn revoked(&self, ids: &BTreeSet<&str>) -> bool {
        ids.contains(self.id.as_str())
    }
    fn check(&mut self) -> Result<()> {
        if !valid_id(&self.id)
            || validate_run_id(&self.run).is_err()
            || self.binding.as_deref().is_some_and(|b| !hash(b))
        {
            return Err("invalid_link");
        }
        match (&self.kind, &self.source, &self.previous_run) {
            (Kind::Repair, Source::GithubReview { pr, round, id }, None)
                if *pr > 0 && *pr <= i64::MAX as u64 && *round > 0 && valid_id(id) => {}
            (Kind::Repair, Source::IndependentReview { run, id }, None)
                if run != &self.run && validate_run_id(run).is_ok() && valid_id(id) => {}
            (Kind::Retry, Source::LocalRecord { id }, Some(prev))
                if validate_run_id(prev).is_ok() && valid_id(id) =>
            {
                if prev == &self.run {
                    return Err("self_retry");
                }
            }
            _ => return Err("invalid_source"),
        }
        if let Scope::Requests { refs } = &mut self.scope {
            if refs.is_empty() || refs.iter().any(|s| !s.strip_prefix("q_").is_some_and(hash)) {
                return Err("invalid_scope");
            }
            refs.sort_unstable();
            refs.dedup();
        }
        Ok(())
    }
}

impl Record {
    pub fn empty(repo: String, task_id: String) -> Self {
        Self {
            schema_version: 1,
            repo,
            task_id,
            links: vec![],
            decisions: vec![],
            revocations: vec![],
        }
    }
    pub fn parse(bytes: &[u8]) -> Result<Self> {
        let mut record: Self = serde_json::from_slice(bytes).map_err(|_| "invalid_links")?;
        if record.schema_version != 1 {
            return Err("unsupported_links_version");
        }
        for link in &mut record.links {
            link.check()?;
        }
        record.normalize()?;
        Ok(record)
    }

    fn normalize(&mut self) -> Result<()> {
        self.links.sort_unstable_by(|a, b| a.id.cmp(&b.id));
        self.links.dedup();
        if self.links.windows(2).any(|w| w[0].id == w[1].id) {
            return Err("id_conflict");
        }
        self.decisions.sort_unstable();
        self.decisions.dedup();
        self.revocations.sort_unstable();
        self.revocations.dedup();
        Ok(())
    }

    pub fn stored(bytes: &[u8]) -> Result<Self> {
        Self::stored_with_reviews(bytes, &mut Reviews::new())
    }

    pub(super) fn stored_with_reviews(bytes: &[u8], reviews: &mut Reviews) -> Result<Self> {
        let r = Self::parse(bytes)?;
        if r.links.is_empty() || r.links.iter().any(|l| l.binding.is_none()) {
            return Err("unbound_link");
        }
        r.check_graph(reviews)?;
        Ok(r)
    }

    pub fn revoked(&self) -> BTreeSet<&str> {
        self.revocations
            .iter()
            .map(|v| v.link_id.as_str())
            .collect()
    }

    // Check the merged graph. A cycle may span multiple, independently valid batches.
    pub(super) fn check_graph(&self, reviews: &mut Reviews) -> Result<()> {
        let links: BTreeMap<_, _> = self.links.iter().map(|l| (l.id.as_str(), l)).collect();
        let mut seen = BTreeSet::new();
        for d in &self.decisions {
            if !links.contains_key(d.link_id.as_str()) {
                return Err("unbound_decision");
            }
            match &d.source {
                Source::LocalRecord { id } | Source::CheckRun { id } if valid_id(id) => {}
                _ => return Err("invalid_decision"),
            }
            if !seen.insert((&d.link_id, &d.source)) {
                return Err("decision_conflict");
            }
        }
        for v in &self.revocations {
            if links
                .get(v.link_id.as_str())
                .and_then(|l| l.binding.as_ref())
                != Some(&v.binding)
            {
                return Err("invalid_revocation");
            }
        }
        let revoked = self.revoked();
        let mut edges: BTreeMap<&str, Vec<&str>> = BTreeMap::new();
        let mut degree = BTreeMap::<&str, usize>::new();
        for link in self.links.iter().filter(|l| !l.revoked(&revoked)) {
            if let Source::GithubReview { pr, round, id } = &link.source
                && reviews
                    .insert(id.clone(), (*pr, *round))
                    .is_some_and(|v| v != (*pr, *round))
            {
                return Err("review_conflict");
            }
            if let Some(prev) = link.previous_run.as_deref() {
                edges.entry(prev).or_default().push(&link.run);
                degree.entry(prev).or_default();
                *degree.entry(&link.run).or_default() += 1;
            }
        }
        let mut ready: Vec<_> = degree
            .iter()
            .filter(|(_, n)| **n == 0)
            .map(|(k, _)| *k)
            .collect();
        while let Some(run) = ready.pop() {
            for next in edges.get(run).into_iter().flatten() {
                let n = degree.get_mut(next).ok_or("missing_run")?;
                *n -= 1;
                if *n == 0 {
                    ready.push(next);
                }
            }
        }
        if degree.values().any(|n| *n != 0) {
            return Err("retry_cycle");
        }
        Ok(())
    }
    pub fn merge(&mut self, mut batch: Self) -> Result<usize> {
        let count = batch.links.len() + batch.decisions.len() + batch.revocations.len();
        if count == 0 {
            return Err("empty_batch");
        }
        let prior: BTreeMap<_, _> = self.links.iter().map(|l| (&l.id, l)).collect();
        for link in &mut batch.links {
            if link.binding.is_some() {
                return Err("author_binding");
            }
            if let Some(old) = prior.get(&link.id) {
                link.binding.clone_from(&old.binding);
                if link != *old {
                    return Err("id_conflict");
                }
            }
        }
        let before = self.links.len() + self.decisions.len() + self.revocations.len();
        self.links.extend(batch.links);
        self.decisions.extend(batch.decisions);
        self.revocations.extend(batch.revocations);
        self.normalize()?;
        Ok(count + before - self.links.len() - self.decisions.len() - self.revocations.len())
    }

    pub fn fingerprint(&self) -> Result<String> {
        digest(self)
    }
}

pub(crate) fn extends(base: &[u8], current: &[u8]) -> bool {
    let (Ok(a), Ok(b)) = (Record::stored(base), Record::stored(current)) else {
        return false;
    };
    a.task_id == b.task_id
        && a.repo == b.repo
        && a.links.iter().all(|l| {
            b.links
                .binary_search_by(|x| x.id.cmp(&l.id))
                .is_ok_and(|i| b.links[i] == *l)
        })
        && a.decisions
            .iter()
            .all(|d| b.decisions.binary_search(d).is_ok())
        && a.revocations
            .iter()
            .all(|v| b.revocations.binary_search(v).is_ok())
}
