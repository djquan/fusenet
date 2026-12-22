#![no_main]

use std::collections::HashSet;

use fusenet_tv::title::worth;
use fusenet_tv::tvmaze::{
    Episode, MAX_EPISODES, MAX_HITS, MAX_TITLE_BYTES, MAX_TITLES, read_episodes, read_search,
    read_show, read_titles,
};
use libfuzzer_sys::fuzz_target;

fn check(episodes: &[Episode]) {
    assert!(episodes.len() <= MAX_EPISODES);
    let mut ids = HashSet::new();
    let mut numbers = HashSet::new();
    for episode in episodes {
        assert!(ids.insert(episode.id), "episode id {} twice", episode.id);
        // A special with no number may share its season with others; a number is listed once.
        if let Some(number) = episode.number {
            assert!(
                numbers.insert((episode.season, number)),
                "S{}E{number} twice",
                episode.season
            );
        }
    }
}

fuzz_target!(|data: &[u8]| {
    let Some((&which, body)) = data.split_first() else {
        return;
    };
    if which % 2 == 1 {
        if let Ok(hits) = read_search(body) {
            assert!(hits.len() <= MAX_HITS);
            hits.iter().for_each(|hit| check(&hit.show.episodes));
        }
        return;
    }
    if which % 8 == 6 {
        if let Ok(titles) = read_titles(body) {
            assert!(titles.len() <= MAX_TITLES);
            for title in &titles {
                assert!(!title.name.is_empty() && title.name.len() <= MAX_TITLE_BYTES);
                let _ = worth(&title.name, &["Show"], Some(2023));
            }
        }
        return;
    }
    if which % 4 == 2 {
        if let Ok(episodes) = read_episodes(body) {
            check(&episodes);
            assert_eq!(
                read_episodes(body).expect("a read that worked works again"),
                episodes
            );
        }
        return;
    }
    let Ok(show) = read_show(body) else {
        return;
    };
    check(&show.episodes);
    assert_eq!(
        read_show(body).expect("a read that worked works again"),
        show
    );

    // The same document written compactly through serde_json's own value type reads the same.
    // A string that no one reads can hold an escape serde_json refuses in a value, such as a
    // lone surrogate, so a document that is no value is not compared.
    let Ok(value) = serde_json::from_slice::<serde_json::Value>(body) else {
        return;
    };
    let compact = serde_json::to_vec(&value).expect("a value is written");
    assert_eq!(read_show(&compact).expect("the compact form reads"), show);
});
