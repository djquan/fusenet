//! The vote on how big a file is, and the name it gets.
//!
//! Every article repeats the file's size in its `=ybegin` line, and posts exist whose articles
//! disagree. Each decoded segment votes; when the file is complete the size with the most votes
//! is the file's, and the segments that voted otherwise are rejected.
//!
//! The `name` of `=ybegin` is no vote: posters hide a file by giving each of its articles a
//! random name of its own, and an article's name says nothing about where its bytes go. A claim
//! takes the name of its earliest article in the file, whatever order the articles arrive in.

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
    /// The size voted for, and the name of the earliest article that voted for it.
    pub(crate) facts: FileFacts,
    pub(crate) votes: u32,
    /// The lowest segment that voted for it, to break ties the same way on every run.
    first: SegmentIndex,
}

#[derive(Debug, Default)]
pub(crate) struct Tally {
    claims: Vec<Claim>,
}

impl Tally {
    /// Records a vote for the size in `facts` and says which claim it went to, or [`OVERFLOW`].
    pub(crate) fn vote(&mut self, facts: FileFacts, segment: SegmentIndex) -> FactsId {
        if let Some(position) = self
            .claims
            .iter()
            .position(|claim| claim.facts.size == facts.size)
        {
            let claim = &mut self.claims[position];
            claim.votes += 1;
            if segment < claim.first {
                claim.first = segment;
                claim.facts.name = facts.name;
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

    #[test]
    fn a_claim_is_named_by_its_earliest_article_whatever_order_they_came_in() {
        let mut tally = Tally::default();
        tally.vote(facts("seventh", 1), at(7));
        tally.vote(facts("second", 1), at(2));
        tally.vote(facts("ninth", 1), at(9));
        assert_eq!(
            tally.leader().unwrap().1.facts.name.as_deref(),
            Some("second")
        );
        tally.vote(
            FileFacts {
                name: None,
                size: 1,
            },
            at(0),
        );
        assert_eq!(
            tally.leader().unwrap().1.facts.name,
            None,
            "an unsafe name in the first article gets the file a generated one"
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
