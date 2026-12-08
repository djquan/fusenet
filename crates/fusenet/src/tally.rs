//! The vote on how big a file is, and the name it gets.
//!
//! Every article repeats the file's size in its `=ybegin` line, and posts exist whose articles
//! disagree. Each decoded segment votes; when the file is complete the size with the most votes
//! is the file's, and the segments that voted otherwise are rejected.
//!
//! The `name` of `=ybegin` is no vote: posters hide a file by giving each of its articles a
//! random name of its own, and an article's name says nothing about where its bytes go. A claim
//! keeps the name its articles agree on; once one disagrees, it takes the NZB's name for the
//! file, as SABnzbd keeps the subject's name over a yEnc name that looks obfuscated. The name
//! changes at most once, and the same articles name a file the same in any order.

use crate::ids::SegmentIndex;
use crate::messages::FileFacts;
use crate::segments::FactsId;

/// More distinct sizes than this are not tallied; their voters are rejected on the spot. A
/// server cannot make the tally grow with the file.
const MAX_CLAIMS: usize = 16;

/// The id of a vote the tally refused to record.
pub(crate) const OVERFLOW: FactsId = FactsId(u8::MAX);

#[derive(Debug)]
pub(crate) struct Claim {
    /// The size voted for, and the name its voters agree on, else the NZB's.
    pub(crate) facts: FileFacts,
    pub(crate) votes: u32,
    /// The lowest segment that voted for it, to break ties the same way on every run.
    first: SegmentIndex,
}

#[derive(Debug, Default)]
pub(crate) struct Tally {
    claims: Vec<Claim>,
    /// The NZB's name for the file, if it is a safe path component.
    listed: Option<String>,
}

impl Tally {
    pub(crate) fn new(listed: Option<String>) -> Self {
        Self {
            claims: Vec::new(),
            listed,
        }
    }

    /// Records a vote for the size in `facts` and says which claim it went to, or [`OVERFLOW`].
    pub(crate) fn vote(&mut self, facts: FileFacts, segment: SegmentIndex) -> FactsId {
        if let Some(position) = self
            .claims
            .iter()
            .position(|claim| claim.facts.size == facts.size)
        {
            let claim = &mut self.claims[position];
            claim.votes += 1;
            claim.first = claim.first.min(segment);
            if claim.facts.name != facts.name {
                claim.facts.name.clone_from(&self.listed);
            }
            return FactsId(position as u8);
        }
        if self.claims.len() >= MAX_CLAIMS {
            return OVERFLOW;
        }
        self.claims.push(Claim {
            facts,
            votes: 1,
            first: segment,
        });
        FactsId((self.claims.len() - 1) as u8)
    }

    /// What the claim `id` says, if there is one.
    pub(crate) fn claim(&self, id: FactsId) -> Option<&Claim> {
        self.claims.get(usize::from(id.0))
    }

    /// Takes back a vote: the segment that cast it is being fetched again.
    pub(crate) fn retract(&mut self, id: FactsId) {
        if let Some(claim) = self.claims.get_mut(usize::from(id.0)) {
            claim.votes = claim.votes.saturating_sub(1);
        }
    }

    /// The claim with the most votes. A tie goes to the claim whose earliest voter is first in
    /// the file.
    pub(crate) fn leader(&self) -> Option<(FactsId, &Claim)> {
        self.claims
            .iter()
            .enumerate()
            .max_by(|(_, a), (_, b)| a.votes.cmp(&b.votes).then(b.first.cmp(&a.first)))
            .map(|(position, claim)| (FactsId(position as u8), claim))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn facts(name: &str, size: u64) -> FileFacts {
        FileFacts {
            name: Some(name.into()),
            size,
        }
    }

    fn at(segment: u32) -> SegmentIndex {
        SegmentIndex::new(segment)
    }

    #[test]
    fn an_empty_tally_has_no_leader() {
        assert!(Tally::default().leader().is_none());
    }

    #[test]
    fn the_majority_wins_whatever_order_the_votes_came_in() {
        let mut tally = Tally::default();
        let liar = tally.vote(facts("a.bin", 999), at(0));
        let truth = tally.vote(facts("a.bin", 100), at(1));
        assert_ne!(liar, truth);
        assert_eq!(tally.vote(facts("a.bin", 100), at(2)), truth);
        let (id, claim) = tally.leader().unwrap();
        assert_eq!((id, claim.facts.size, claim.votes), (truth, 100, 2));
    }

    #[test]
    fn only_the_size_is_voted_on() {
        let mut tally = Tally::default();
        let a = tally.vote(facts("a.bin", 100), at(0));
        let b = tally.vote(facts("b.bin", 100), at(1));
        let none = FileFacts {
            name: None,
            size: 100,
        };
        assert_eq!(tally.vote(none, at(2)), a);
        assert_eq!(a, b, "posters give each article a name of its own");
        assert_ne!(tally.vote(facts("a.bin", 200), at(3)), a);
        let (id, claim) = tally.leader().unwrap();
        assert_eq!((id, claim.facts.size, claim.votes), (a, 100, 3));
    }

    fn named(name: Option<&str>) -> FileFacts {
        FileFacts {
            name: name.map(str::to_owned),
            size: 1,
        }
    }

    /// The name the claim of `names`, voted in this order, ends with, and every name it had.
    fn names_of(
        listed: Option<&str>,
        names: &[Option<&str>],
    ) -> (Option<String>, Vec<Option<String>>) {
        let mut tally = Tally::new(listed.map(str::to_owned));
        let mut had: Vec<Option<String>> = Vec::new();
        for (segment, name) in names.iter().enumerate() {
            tally.vote(named(*name), at(segment as u32));
            let now = tally.leader().unwrap().1.facts.name.clone();
            if had.last() != Some(&now) {
                had.push(now);
            }
        }
        (tally.leader().unwrap().1.facts.name.clone(), had)
    }

    #[test]
    fn articles_that_agree_on_a_name_keep_it_whatever_the_nzb_says() {
        let same = [Some("Real.Name.mkv"); 5];
        assert_eq!(
            names_of(Some("b082fa0b"), &same).0.as_deref(),
            Some("Real.Name.mkv")
        );
        assert_eq!(names_of(None, &same).0.as_deref(), Some("Real.Name.mkv"));
        assert_eq!(
            names_of(Some("x.bin"), &[None, None]).0,
            None,
            "articles that agree on no safe name get the file a generated one"
        );
    }

    #[test]
    fn articles_that_disagree_take_the_nzb_name_in_every_order() {
        let names = [Some("a"), Some("b"), Some("a"), None, Some("c")];
        let mut order: Vec<usize> = (0..names.len()).collect();
        // Every rotation and its reverse: the first article differs each time.
        for turn in 0..names.len() {
            order.rotate_left(1);
            for reversed in [false, true] {
                let mut voted: Vec<Option<&str>> = order.iter().map(|&at| names[at]).collect();
                if reversed {
                    voted.reverse();
                }
                let (name, _) = names_of(Some("posted.mp4"), &voted);
                assert_eq!(
                    name.as_deref(),
                    Some("posted.mp4"),
                    "turn {turn}: {voted:?}"
                );
                assert_eq!(
                    names_of(None, &voted).0,
                    None,
                    "no NZB name: a generated one"
                );
            }
        }
        assert_eq!(
            names_of(Some("x.bin"), &[None, Some("a")]).0.as_deref(),
            Some("x.bin"),
            "an unsafe name in one article is a disagreement"
        );
    }

    #[test]
    fn a_claim_changes_its_name_at_most_once_so_the_journal_names_it_twice_at_most() {
        let random: Vec<String> = (0..1000).map(|n| format!("{n:032x}")).collect();
        let voted: Vec<Option<&str>> = random
            .iter()
            .map(|name| Some(name.as_str()))
            .rev()
            .collect();
        let (name, had) = names_of(Some("posted.mp4"), &voted);
        assert_eq!(name.as_deref(), Some("posted.mp4"));
        assert_eq!(
            had,
            [Some(random[999].clone()), Some("posted.mp4".to_owned())]
        );
        let (_, had) = names_of(Some("posted.mp4"), &[Some("posted.mp4"), Some("other")]);
        assert_eq!(
            had,
            [Some("posted.mp4".to_owned())],
            "the NZB's name from the start"
        );
    }

    #[test]
    fn a_claim_restored_from_the_journal_folds_into_the_same_name() {
        // A journal records a claim's name as it was: the first article's, or the NZB's once
        // one disagreed. Voting those back gives the name the articles themselves would.
        assert_eq!(
            names_of(
                Some("posted.mp4"),
                &[Some("r7"), Some("posted.mp4"), Some("r7")]
            )
            .0
            .as_deref(),
            Some("posted.mp4")
        );
        assert_eq!(
            names_of(Some("posted.mp4"), &[Some("r7"), Some("r7")])
                .0
                .as_deref(),
            Some("r7")
        );
    }

    #[test]
    fn a_tie_goes_to_the_size_whose_earliest_article_is_first_in_the_file() {
        let mut tally = Tally::default();
        tally.vote(facts("x", 70), at(7));
        let early = tally.vote(facts("x", 20), at(2));
        assert_eq!(tally.leader().unwrap().0, early);
        tally.vote(facts("x", 70), at(1));
        tally.vote(facts("x", 20), at(9));
        assert_eq!(tally.leader().unwrap().1.facts.size, 70);
    }

    #[test]
    fn a_retracted_vote_no_longer_counts() {
        let mut tally = Tally::default();
        tally.vote(facts("a.bin", 100), at(0));
        let liar = tally.vote(facts("a.bin", 999), at(1));
        tally.vote(facts("a.bin", 999), at(2));
        assert_eq!(tally.leader().unwrap().1.facts.size, 999);
        tally.retract(liar);
        assert_eq!(tally.leader().unwrap().1.facts.size, 100);
        tally.retract(FactsId(9));
    }

    #[test]
    fn distinct_claims_past_the_cap_are_refused_but_known_ones_still_count() {
        let mut tally = Tally::default();
        for n in 0..MAX_CLAIMS as u64 {
            assert_ne!(tally.vote(facts("x", n), at(n as u32)), OVERFLOW);
        }
        assert_eq!(tally.vote(facts("x", 1000), at(99)), OVERFLOW);
        assert_ne!(tally.vote(facts("x", 3), at(100)), OVERFLOW);
        assert_eq!(tally.leader().unwrap().1.facts.size, 3);
    }
}
