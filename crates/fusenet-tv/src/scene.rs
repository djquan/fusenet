//! Explicit exceptions to the release numbers of one show. Files and requests go opposite ways
//! through the same one-to-one mapping. Season and absolute numbers have separate namespaces.

use std::collections::BTreeMap;
use std::str::FromStr;

type Key = (u16, u16);

/// The numbers of releases that differ from the listing of a show. Each line gives a source
/// episode or inclusive range and the first listed episode, for example `S02E01-08 = S01E09`
/// or `#13 = S02E01`. Nothing else in a season shifts implicitly.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Scene {
    text: String,
    episodes: BTreeMap<Key, Key>,
    releases: BTreeMap<Key, Key>,
    pub(crate) absolute: BTreeMap<u16, Key>,
    pub(crate) counts: BTreeMap<Key, u16>,
}

impl Scene {
    /// The form of the exceptions the user saved.
    pub fn text(&self) -> &str {
        &self.text
    }

    /// Every destination to validate against the listing at save time.
    pub fn targets(&self) -> impl Iterator<Item = Key> + '_ {
        self.releases.keys().chain(self.counts.keys()).copied()
    }

    /// The release number to ask for. A reassigned number cannot name two episodes.
    pub fn source(&self, listed: Key) -> Option<Key> {
        self.releases
            .get(&listed)
            .copied()
            .or_else(|| (!self.episodes.contains_key(&listed)).then_some(listed))
    }

    pub(crate) fn target(&self, source: Key) -> Option<Key> {
        self.episodes
            .get(&source)
            .copied()
            .or_else(|| (!self.releases.contains_key(&source)).then_some(source))
    }

    /// Whether any SxxEyy number is different.
    pub fn maps_seasons(&self) -> bool {
        !self.episodes.is_empty()
    }

    pub(crate) fn affected(&self) -> impl Iterator<Item = u16> + '_ {
        self.episodes
            .keys()
            .chain(self.releases.keys())
            .map(|key| key.0)
    }

    fn add(&mut self, line: &str) -> Option<()> {
        let (from, to) = line.split_once('=')?;
        let (season, first) = key(to.trim())?;
        let source = from.trim();
        let (start, last) = source.split_once('-').unwrap_or((source, ""));
        let (of, start) = match start.strip_prefix('#') {
            Some(absolute) => (None, positive(absolute)?),
            None => {
                let (of, n) = key(start)?;
                (Some(of), n)
            }
        };
        let last = if source.contains('-') {
            positive(last)?
        } else {
            start
        };
        let span = last.checked_sub(start)?;
        if usize::from(span) + 1 + self.episodes.len() + self.absolute.len() > 1024 {
            return None;
        }
        for step in 0..=span {
            let target = (season, first.checked_add(step)?);
            let n = start + step;
            let duplicate = if let Some(of) = of {
                self.episodes.insert((of, n), target).is_some()
                    || self.releases.insert(target, (of, n)).is_some()
            } else {
                self.absolute.insert(n, target).is_some() || self.counts.insert(target, n).is_some()
            };
            if duplicate {
                return None;
            }
        }
        Some(())
    }
}

fn key(text: &str) -> Option<Key> {
    let (season, episode) = text.strip_prefix('S')?.split_once('E')?;
    Some((integer(season)?, positive(episode)?))
}

fn integer(text: &str) -> Option<u16> {
    text.bytes()
        .all(|byte| byte.is_ascii_digit())
        .then(|| text.parse().ok())?
}

fn positive(text: &str) -> Option<u16> {
    integer(text).filter(|n| *n != 0)
}

/// A malformed, ambiguous or excessive scene mapping.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum SceneError {
    /// The input is too long to store.
    #[error("Scene numbering exceeds 4096 bytes or 64 lines")]
    TooLong,
    /// A bad line, starting at one.
    #[error("Invalid or overlapping scene numbering on line {0} (1024 episodes maximum)")]
    Line(usize),
}

impl FromStr for Scene {
    type Err = SceneError;

    fn from_str(text: &str) -> Result<Self, Self::Err> {
        if text.len() > 4096 || text.lines().count() > 64 {
            return Err(SceneError::TooLong);
        }
        let mut scene = Self::default();
        for (i, line) in text.lines().enumerate() {
            let line = line.trim();
            if !line.is_empty() {
                scene
                    .add(&line.to_ascii_uppercase())
                    .ok_or(SceneError::Line(i + 1))?;
            }
        }
        scene.text = text.trim().replace("\r\n", "\n");
        Ok(scene)
    }
}
