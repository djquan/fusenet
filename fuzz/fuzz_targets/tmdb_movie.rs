#![no_main]

use fusenet_tv::tmdb::{MAX_HITS, MAX_TITLE_BYTES, imdb_number, read_movie, read_search};
use libfuzzer_sys::fuzz_target;

fn is_line(text: &str) -> bool {
    !text.is_empty() && text.len() <= MAX_TITLE_BYTES && !text.contains(char::is_control)
}

fuzz_target!(|data: &[u8]| {
    let Some((&which, body)) = data.split_first() else {
        return;
    };
    if which % 2 == 1 {
        if let Ok(hits) = read_search(body) {
            assert!(hits.len() <= MAX_HITS);
            assert!(hits.iter().all(|hit| hit.id != 0 && is_line(&hit.title)));
        }
        return;
    }
    let Ok(movie) = read_movie(body, "US") else {
        return;
    };
    assert!(movie.id != 0 && is_line(&movie.title));
    assert!(movie.original.as_deref().is_none_or(is_line));
    assert!(movie.status.as_deref().is_none_or(is_line));
    assert!(
        movie
            .imdb
            .as_deref()
            .is_none_or(|id| imdb_number(id).is_some())
    );
    assert_eq!(
        read_movie(body, "US").expect("a read that worked works again"),
        movie
    );
});
