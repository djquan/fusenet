//! Keep a few examples of what the rules declined at search time. A change
//! to the profile later must not rewrite the explanation in Activity.

use fusenet_tv::choose::{Offer, Rejection};
use fusenet_tv::formats::Refusal;
use fusenet_tv::movie::Flaw;
use fusenet_tv::upgrade::Wish;

use crate::add::name::{blank_url_keys, without_password};

#[derive(Default, Debug)]
pub(crate) struct Sample {
    examined: usize,
    examples: Vec<(String, String)>,
}

impl Sample {
    /// Bound the work across pages and seasons as well as the stored titles.
    /// Skip unrelated hits and blocks, which are recorded at settlement.
    pub fn consider(
        &mut self,
        wish: &Wish,
        offers: &[Offer],
        assess: impl Fn(&Offer) -> Option<Rejection>,
    ) {
        for offer in offers {
            if self.examples.len() >= 3 || self.examined >= 24 {
                break;
            }
            self.examined += 1;
            let Some(reason) = assess(offer) else {
                continue;
            };
            if matches!(
                reason,
                Rejection::Identity | Rejection::Blocked | Rejection::Coverage
            ) {
                continue;
            }
            let mut title = blank_url_keys(&without_password(&offer.title));
            title.truncate(title.floor_char_boundary(384));
            if !title.is_empty() && !self.examples.iter().any(|(name, _)| *name == title) {
                self.examples.push((title, explain(wish, offer, reason)));
            }
        }
    }

    pub fn json(&self) -> Option<String> {
        if self.examples.is_empty() {
            return None;
        }
        serde_json::to_string(&self.examples).ok()
    }
}

pub(crate) fn explain(wish: &Wish, offer: &Offer, reason: Rejection) -> String {
    let rules = wish.resolution.rules();
    match reason {
        Rejection::Resolution => "Outside profile",
        Rejection::Identity => "Title, year, ID or numbering mismatch",
        Rejection::Blocked => "Blocked or previously grabbed",
        Rejection::Coverage => "Episodes not wanted or already covered",
        Rejection::Unaired => "Season still airing",
        Rejection::Held => "No upgrade for this file",
        Rejection::Dubbed => "Unrequested dub",
        Rejection::Flaw(Flaw::Leaked) => "Cam, screener or leak",
        Rejection::Flaw(Flaw::ThreeD) => "3D release",
        Rejection::Flaw(Flaw::Disc) => "Disc image",
        Rejection::Flaw(Flaw::Several) => "Collection or series",
        Rejection::Flaw(Flaw::Extra) => "Extra or trailer",
        Rejection::Format(Refusal::Delay) => return format!("Minimum age {} min", rules.delay()),
        Rejection::Format(Refusal::Size) if offer.size == 0 => "Size unknown",
        Rejection::Format(Refusal::Size)
            if offer.size < u64::from(rules.smallest()) * 1024 * 1024 =>
        {
            return format!("Below {} MiB minimum", rules.smallest());
        }
        Rejection::Format(Refusal::Size) => {
            return format!("Above {} MiB maximum", rules.largest());
        }
        Rejection::Format(Refusal::Missing(line)) => {
            return format!("Missing required format {line}");
        }
        Rejection::Format(Refusal::Rejected(line)) => return format!("Rejected by rule {line}"),
        Rejection::Format(Refusal::Score(score)) => {
            return format!("Score {score} below {}", rules.minimum());
        }
    }
    .to_owned()
}
