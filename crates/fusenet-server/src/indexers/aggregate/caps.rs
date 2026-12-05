//! The caps the aggregate serves (HP9): every search function that any indexer offers with every
//! parameter any of them takes, the standard categories, and pages of 100.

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
        for cap in all
            .iter()
            .filter_map(|caps| caps.searching.get(function))
            .filter(|cap| cap.available)
        {
            offered.available = true;
            for param in &cap.params {
                if !offered.params.contains(param) {
                    offered.params.push(param.clone());
                }
            }
        }
    }
    union
}
