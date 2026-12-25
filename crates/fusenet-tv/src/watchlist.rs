//! The movie IDs in a pasted IMDb list or Trakt watchlist. Titles, URLs and notes stay local.

use serde::Deserialize;

use crate::json::Capped;
use crate::tmdb::imdb_number;

const MAX_ROWS: usize = 500;

#[derive(Debug, PartialEq, Eq)]
pub enum MovieId {
    Imdb(String),
    Tmdb(u32),
}

/// Reject a malformed export as a whole. Each row either names one movie or is a TV entry.
pub fn read(text: &str) -> Option<Vec<MovieId>> {
    if text.len() > 64 * 1024 {
        return None;
    }
    let text = text.trim().trim_start_matches('\u{feff}');
    let movies = if text.starts_with('[') {
        trakt(text)?
    } else {
        imdb(text)?
    };
    (!movies.is_empty()).then_some(movies)
}

#[derive(Deserialize)]
struct Item {
    #[serde(rename = "type")]
    kind: Option<String>,
    movie: Option<Movie>,
}

#[derive(Deserialize)]
struct Movie {
    ids: Ids,
}

#[derive(Deserialize)]
struct Ids {
    tmdb: Option<u32>,
    imdb: Option<String>,
}

fn trakt(text: &str) -> Option<Vec<MovieId>> {
    let entries: Capped<Item, MAX_ROWS> = serde_json::from_str(text).ok()?;
    if entries.overflow {
        return None;
    }
    let mut movies = Vec::new();
    for item in entries.items {
        match item.kind.as_deref() {
            Some("show" | "season" | "episode" | "person") => continue,
            Some("movie") | None => {}
            _ => return None,
        }
        let ids = item.movie?.ids;
        let id = match ids.tmdb {
            Some(tmdb) if tmdb > 0 => MovieId::Tmdb(tmdb),
            _ => imdb_id(ids.imdb.as_deref()?)?,
        };
        movies.push(id);
    }
    Some(movies)
}

fn imdb_id(text: &str) -> Option<MovieId> {
    let id = text.trim();
    imdb_number(id)?;
    Some(MovieId::Imdb(id.to_owned()))
}

fn imdb(mut text: &str) -> Option<Vec<MovieId>> {
    let headers = record(&mut text)?;
    let column = |name| {
        headers
            .iter()
            .position(|header| header.trim().eq_ignore_ascii_case(name))
    };
    let id = column("Const")?;
    let kind = column("Title Type");
    let mut movies = Vec::new();
    for _ in 0..MAX_ROWS {
        if text.is_empty() {
            break;
        }
        let row = record(&mut text)?;
        if row.len() != headers.len() {
            return None;
        }
        if let Some(index) = kind {
            match row[index].trim().to_ascii_lowercase().as_str() {
                "movie" | "tv movie" | "tvmovie" | "short" | "video" => {}
                _ => continue,
            }
        }
        movies.push(imdb_id(&row[id])?);
    }
    text.is_empty().then_some(movies)
}

/// A quoted CSV field can contain a comma, an embedded newline or a doubled quote.
fn record(text: &mut &str) -> Option<Vec<String>> {
    let mut row = Vec::new();
    loop {
        if row.len() == 128 {
            return None;
        }
        let mut field = String::new();
        if let Some(rest) = text.strip_prefix('"') {
            *text = rest;
            loop {
                let (part, rest) = text.split_once('"')?;
                field.push_str(part);
                *text = rest;
                let Some(rest) = rest.strip_prefix('"') else {
                    break;
                };
                *text = rest;
                field.push('"');
            }
        } else {
            let end = text.find([',', '\r', '\n', '"']).unwrap_or(text.len());
            field.push_str(&text[..end]);
            *text = &text[end..];
        }
        row.push(field);
        if let Some(rest) = text.strip_prefix(',') {
            *text = rest;
        } else {
            if !text.is_empty() {
                *text = text
                    .strip_prefix("\r\n")
                    .or_else(|| text.strip_prefix('\n'))?;
            }
            return Some(row);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quoted_csv_is_one_record_and_a_bad_trailer_discards_the_batch() {
        let one = "Const,Title\r\n\"tt00123\",\"Some \"\"film\"\",\nvolume 1\"";
        assert_eq!(read(one), Some(vec![MovieId::Imdb("tt00123".into())]));
        for tail in ["bad", "\nnot-an-id,x", "\ntt2,\"open", "\ntt3,x,y"] {
            assert!(read(&format!("{one}{tail}")).is_none());
        }
        assert!(read(&format!("Const\n{}", "tt1\n".repeat(MAX_ROWS + 1))).is_none());
        assert!(read(r#"[{"movie":{"ids":{"tmdb":0}}}]"#).is_none());
    }
}
