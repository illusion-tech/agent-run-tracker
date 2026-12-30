//! Evidence retained while selecting records. It is never part of an event.

/// Only expose unambiguous engine versions. In particular, an arbitrary
/// suffix from a log may contain a local path, a command or a session ID.
#[derive(Debug, Default)]
enum Version {
    #[default]
    Missing,
    Observed(String),
    Conflict,
    Invalid,
}

/// Native identities retained by the adapter *after* any session selection.
/// A registration can bind only one session. Keep raw IDs out of diagnostics.
#[derive(Debug, Default, PartialEq, Eq)]
pub enum Session {
    #[default]
    Missing,
    One(crate::identity::PublicAnchor),
    Multiple,
}

/// The native boundaries, version and session used to select records.
/// Do not serialize this as part of an import's diagnostics.
#[derive(Debug, Default)]
pub struct Evidence {
    version: Version,
    pub session: Session,
    pub positions: Option<(u64, u64)>,
    pub times: Option<(i64, i64)>,
    pub missing_times: usize,
    /// Local fingerprints of cumulative readings used by selected turns.
    /// A replay can have the same delta with a different baseline.
    pub counter_evidence: Vec<crate::identity::PublicAnchor>,
}

fn include<T: Copy + Ord>(bounds: &mut Option<(T, T)>, value: T) {
    let (first, last) = bounds.get_or_insert((value, value));
    *first = value.min(*first);
    *last = value.max(*last);
}

/// A public version cannot contain a machine name, path or account.
pub fn valid_version(text: &str) -> bool {
    text.len() <= 20
        && text.split('.').count() == 3
        && text
            .split('.')
            .all(|part| (1..=6).contains(&part.len()) && part.bytes().all(|b| b.is_ascii_digit()))
}

impl Evidence {
    /// Record the actual session used by a reader. Repeated IDs agree,
    /// and later observations cannot undo a conflict.
    pub fn observe_session(&mut self, native: &str) {
        if native.is_empty() {
            return;
        }
        let id = crate::registration::session_anchor(native);
        match &self.session {
            Session::Missing => self.session = Session::One(id),
            Session::One(first) if first != &id => self.session = Session::Multiple,
            _ => {}
        }
    }

    pub fn position(&mut self, value: u64) {
        include(&mut self.positions, value);
    }

    pub fn time(&mut self, value: Option<i64>) {
        if let Some(at) = value {
            include(&mut self.times, at);
        } else {
            self.missing_times += 1;
        }
    }

    pub(crate) fn observe_version(&mut self, value: Option<&str>) {
        let Some(text) = value else { return };
        if !valid_version(text) {
            self.version = Version::Invalid;
            return;
        }
        match &self.version {
            Version::Missing => self.version = Version::Observed(text.to_owned()),
            Version::Observed(first) if first != text => self.version = Version::Conflict,
            _ => {}
        }
    }

    /// # Errors
    /// Returns the reason the version cannot safely be reported.
    pub fn version(&self) -> Result<&str, &'static str> {
        match &self.version {
            Version::Observed(version) => Ok(version),
            Version::Missing => Err("missing"),
            Version::Conflict => Err("conflict"),
            Version::Invalid => Err("invalid"),
        }
    }
}
