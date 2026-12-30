//! Per-title custom formats. Each line requires, rejects or scores one of several phrases.

use crate::choose::{Offer, ResolutionFilter};
use crate::preferences::Preferences;
use std::fmt;
use std::sync::Arc;

/// Upper bound for indexed searches for recent files.
pub const MAX_DAYS: u16 = 90;

/// One title's profile with additional filters.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Custom {
    pub(crate) base: ResolutionFilter,
    pub(crate) rules: Rules,
}

/// Checked limits and weighted alternatives. Sizes are whole MiB, zero for no limit.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Rules {
    days: u16,
    delay: u16,
    smallest: u32,
    largest: u32,
    minimum: i32,
    cutoff: Option<i32>,
    preferences: Preferences,
    text: String,
    lines: Vec<Line>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Line {
    action: Action,
    terms: Vec<Term>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Action {
    Require,
    Reject,
    Score(i16),
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Term {
    Group(String),
    Edition(String),
    Phrase(String),
}

/// What disqualifies the release. Line numbers start at one.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Refusal {
    /// The delay has not elapsed, or the release has no posting date.
    Delay,
    /// A size limit is set and the size is missing or outside it.
    Size,
    /// A required line did not match.
    Missing(usize),
    /// A rejected line matched.
    Rejected(usize),
    /// The score failed to reach the minimum.
    Score(i32),
}

/// Settings that leave a release alone.
pub static DEFAULT: Rules = Rules {
    days: 14,
    delay: 0,
    smallest: 0,
    largest: 0,
    minimum: 0,
    cutoff: None,
    preferences: Preferences::EMPTY,
    text: String::new(),
    lines: Vec::new(),
};

impl ResolutionFilter {
    /// The underlying named choice or resolution.
    pub fn base(&self) -> &Self {
        match self {
            Self::Custom(custom) => &custom.base,
            _ => self,
        }
    }

    /// The extra limits on releases, including the default 14-day upgrade window.
    pub fn rules(&self) -> &Rules {
        match self {
            Self::Custom(custom) => &custom.rules,
            _ => &DEFAULT,
        }
    }

    /// Replaces the extra limits without changing the cutoff.
    pub fn with_rules(&self, rules: Rules) -> Self {
        let base = self.base().clone();
        if rules == DEFAULT {
            base
        } else {
            Self::Custom(Arc::new(Custom { base, rules }))
        }
    }
}

impl Rules {
    /// Reads the six fields of the form. The first field also bounds the scan of recent files.
    pub fn read(
        days: u16,
        delay: u16,
        smallest: u32,
        largest: u32,
        minimum: i32,
        text: &str,
    ) -> Option<Self> {
        if !(1..=MAX_DAYS).contains(&days)
            || delay > 10080
            || (largest > 0 && largest < smallest)
            || text.len() > 4096
            || text.lines().count() > 64
            || text.contains('\0')
        {
            return None;
        }
        let text = text.trim().replace("\r\n", "\n");
        let lines = text.lines().map(Line::read).collect::<Option<_>>()?;
        Some(Self {
            days,
            delay,
            smallest,
            largest,
            minimum,
            cutoff: None,
            preferences: Preferences::default(),
            text,
            lines,
        })
    }

    pub(crate) fn parse(text: &str) -> Option<Self> {
        let mut values = text.splitn(6, '|');
        let days = values.next()?.parse().ok()?;
        let delay = values.next()?.parse().ok()?;
        let smallest = values.next()?.parse().ok()?;
        let largest = values.next()?.parse().ok()?;
        let score = values.next()?;
        let (cutoff, minimum) = match score.strip_prefix('@') {
            Some(both) => {
                let (cutoff, minimum) = both.split_once(':')?;
                (Some(cutoff.parse().ok()?), minimum)
            }
            None => (None, score),
        };
        // Keep the window and optional |@ cutoff prefixes readable by the
        // scheduler. The last field is still the untouched custom rule text.
        let (minimum, preferences) = match minimum.split_once('~') {
            Some((value, prefs)) => (value, Preferences::parse(prefs)?),
            None => (minimum, Preferences::default()),
        };
        Some(
            Self::read(
                days,
                delay,
                smallest,
                largest,
                minimum.parse().ok()?,
                values.next()?,
            )?
            .with_score_cutoff(cutoff)
            .with_preferences(preferences),
        )
    }

    /// Days after the first file during which an upgrade may replace it.
    pub fn days(&self) -> u16 {
        self.days
    }
    /// Minimum posting age in minutes.
    pub fn delay(&self) -> u16 {
        self.delay
    }
    /// Smallest acceptable release in MiB.
    pub fn smallest(&self) -> u32 {
        self.smallest
    }
    /// Largest acceptable release in MiB.
    pub fn largest(&self) -> u32 {
        self.largest
    }
    /// Lowest acceptable score.
    pub fn minimum(&self) -> i32 {
        self.minimum
    }
    /// Stops same-resolution format upgrades at this score. None leaves them disabled.
    pub fn score_cutoff(&self) -> Option<i32> {
        self.cutoff
    }

    /// Sets or clears the optional score target.
    pub fn with_score_cutoff(mut self, cutoff: Option<i32>) -> Self {
        self.cutoff = cutoff;
        self
    }

    /// Set the release-name preferences without rewriting custom rules.
    pub fn with_preferences(mut self, preferences: Preferences) -> Self {
        self.preferences = preferences;
        self
    }

    /// The release-name and storage preferences.
    pub fn preferences(&self) -> Preferences {
        self.preferences
    }

    /// The stored release is scored under today's weights. It may predate today's
    /// requirements, so a rejection or an unknown archive size cannot erase its points.
    pub fn held_score(&self, title: &str) -> Option<i32> {
        self.cutoff?;
        (!title.trim().is_empty()).then(|| self.evaluate(title).0)
    }

    /// Recheck a candidate's name when it is about to replace a file.
    pub fn replacement_score(&self, title: &str) -> Option<i32> {
        self.cutoff?;
        let (score, refusal) = self.evaluate(title);
        refusal.is_none().then_some(score)
    }

    /// The rules as entered, with normalized line endings.
    pub fn text(&self) -> &str {
        &self.text
    }

    /// A new search can reconsider this release when its minimum age elapses.
    pub(crate) fn delayed_until(&self, offer: &Offer, now: i64) -> Option<i64> {
        let posted = offer.posted?;
        let at = posted.checked_add(i64::from(self.delay) * 60)?;
        (self.delay != 0 && posted <= now && now < at).then_some(at)
    }

    /// The sum of the matching weighted lines, or the reason this release must wait or be refused.
    pub fn score(&self, offer: &Offer, now: i64) -> Result<i32, Refusal> {
        if self.delay > 0
            && offer
                .posted
                .is_none_or(|at| now.saturating_sub(at) < i64::from(self.delay) * 60)
        {
            return Err(Refusal::Delay);
        }
        let bytes = |mib| u64::from(mib) * 1024 * 1024;
        if offer.size < bytes(self.smallest)
            || (self.largest > 0 && (offer.size == 0 || offer.size > bytes(self.largest)))
        {
            return Err(Refusal::Size);
        }
        self.score_name(&offer.title)
    }

    /// Apply only rules that can be checked from a release name, without
    /// assuming a post time or equating archive size with video file size.
    pub fn score_name(&self, title: &str) -> Result<i32, Refusal> {
        let (score, refusal) = self.evaluate(title);
        refusal.map_or(Ok(score), Err)
    }

    fn evaluate(&self, title: &str) -> (i32, Option<Refusal>) {
        self.evaluate_with(title, |_| {})
    }

    /// Weighted rules that contributed to this title's score, in their original order.
    pub fn contributions(&self, title: &str) -> Vec<&str> {
        let lines: Vec<_> = self.text.lines().collect();
        let mut matched: Vec<_> = self.preferences.matches(title).collect();
        self.evaluate_with(title, |index| {
            if let Some(&line) = lines.get(index) {
                matched.push(line);
            }
        });
        matched
    }

    fn evaluate_with(&self, title: &str, mut matched: impl FnMut(usize)) -> (i32, Option<Refusal>) {
        let name = if self.lines.is_empty() {
            String::new()
        } else {
            phrase(title)
        };
        let mut refusal = None;
        let editions = std::cell::OnceCell::new();
        let mut score = self.preferences.matches(title).map(|_| 5).sum::<i32>();
        for (index, line) in self.lines.iter().enumerate() {
            let matches = line
                .terms
                .iter()
                .any(|term| term.matches(&name, title, &editions));
            match line.action {
                Action::Require if !matches && refusal.is_none() => {
                    refusal = Some(Refusal::Missing(index + 1))
                }
                Action::Reject if matches && refusal.is_none() => {
                    refusal = Some(Refusal::Rejected(index + 1))
                }
                Action::Score(weight) if matches => {
                    score += i32::from(weight);
                    matched(index);
                }
                _ => {}
            }
        }
        if score < self.minimum && refusal.is_none() {
            refusal = Some(Refusal::Score(score));
        }
        (score, refusal)
    }

    pub(crate) fn permits_dub(&self, title: &str) -> bool {
        self.preferences.permits_dub(title)
            || self.lines.iter().any(|line| {
                matches!(line.action, Action::Require | Action::Score(1..))
                    && line.terms.iter().any(|term| match term {
                        Term::Phrase(word) => {
                            crate::movie::LANGUAGES.contains(&word.trim())
                                && phrase(title).contains(word)
                        }
                        Term::Group(_) | Term::Edition(_) => false,
                    })
            })
    }
}

impl fmt::Display for Rules {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "{}|{}|{}|{}|",
            self.days, self.delay, self.smallest, self.largest
        )?;
        if let Some(cutoff) = self.cutoff {
            write!(f, "@{cutoff}:")?;
        }
        write!(f, "{}", self.minimum)?;
        if self.preferences != Preferences::default() {
            write!(f, "~{}", self.preferences)?;
        }
        write!(f, "|{}", self.text)
    }
}

impl Line {
    fn read(line: &str) -> Option<Self> {
        let (action, alternatives) = line.trim().split_once(char::is_whitespace)?;
        let action = match action {
            "require" => Action::Require,
            "reject" => Action::Reject,
            weight => Action::Score(weight.parse().ok()?),
        };
        let terms = alternatives
            .split('|')
            .map(|term| {
                let term = term.trim();
                if term.len() > 128 || !term.contains(char::is_alphanumeric) {
                    return None;
                }
                if let Some(group) = term.strip_prefix("group:") {
                    return group
                        .contains(char::is_alphanumeric)
                        .then(|| Term::Group(group.to_owned()));
                }
                if let Some(cut) = term.strip_prefix("edition:") {
                    return cut
                        .contains(char::is_alphanumeric)
                        .then(|| Term::Edition(phrase(cut)));
                }
                Some(Term::Phrase(phrase(term)))
            })
            .collect::<Option<_>>()?;
        Some(Self { action, terms })
    }
}

impl Term {
    fn matches(&self, name: &str, title: &str, editions: &std::cell::OnceCell<String>) -> bool {
        match self {
            Self::Phrase(words) => name.contains(words),
            Self::Edition(cut) => {
                let labels = editions.get_or_init(|| {
                    phrase(crate::movie::edition_labels(title).unwrap_or_default())
                });
                match cut.trim() {
                    "director s cut" | "directors cut" | "director cut" | "directorscut" | "dc" => {
                        [
                            " director s cut ",
                            " directors cut ",
                            " director cut ",
                            " directorscut ",
                            " dc ",
                        ]
                        .iter()
                        .any(|label| labels.contains(label))
                    }
                    "extended" | "extended cut" | "extended edition" | "extended version" => {
                        labels.contains(" extended ") || labels.contains(" extendedcut ")
                    }
                    _ => labels.contains(cut),
                }
            }
            Self::Group(group) => title
                .rsplit_once('-')
                .is_some_and(|(_, suffix)| suffix.eq_ignore_ascii_case(group)),
        }
    }
}

pub(crate) fn phrase(text: &str) -> String {
    let mut words = String::from(" ");
    for word in text
        .split(|c: char| !c.is_alphanumeric())
        .filter(|word| !word.is_empty())
    {
        words.push_str(&word.to_lowercase());
        words.push(' ');
    }
    words
}
