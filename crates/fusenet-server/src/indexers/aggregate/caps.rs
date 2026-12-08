//! The caps the aggregate serves (HP9): every search function that any indexer offers with every
//! parameter any of them takes, the standard categories, and pages of 100.

use std::collections::HashSet;

use fusenet_newznab::{Caps, CapsCategory, Function, Limits};

/// The union of `all`, under fusenet's name. A parameter appears once, in the order it was first
/// seen. A site category of an indexer is not in it, because its number means nothing on another
/// indexer.
pub fn union_caps(all: &[&Caps]) -> Caps {
    let mut union = Caps {
        server_title: Some("fusenet".to_owned()),
        limits: Limits::default(),
        categories: CapsCategory::standard_tree(),
        ..Caps::default()
    };
    for function in Function::ALL {
        let Some(offered) = union.searching.get_mut(function) else {
            continue;
        };
        let mut seen = HashSet::new();
        for cap in all
            .iter()
            .filter_map(|caps| caps.searching.get(function))
            .filter(|cap| cap.available)
        {
            offered.available = true;
            for param in &cap.params {
                if seen.insert(param) {
                    offered.params.push(param.clone());
                }
            }
        }
    }
    union
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, Instant};

    use fusenet_newznab::{SearchCap, SearchParam};

    use super::*;

    #[test]
    fn caps_that_list_many_distinct_parameters_are_merged_in_one_pass() {
        let mut caps = Caps::default();
        caps.searching.tv = SearchCap {
            available: true,
            params: (0..100_000)
                .map(|n| SearchParam::parse(&format!("p{n}")))
                .collect(),
            engine: None,
        };
        let started = Instant::now();
        let union = union_caps(&[&caps, &caps]);
        let took = started.elapsed();
        assert_eq!(union.searching.tv.params, caps.searching.tv.params);
        // timing: a ceiling far beyond the work, milliseconds for one pass; a merge that compares
        // each parameter with every other takes minutes.
        assert!(took < Duration::from_secs(20), "the merge took {took:?}");
    }
}
