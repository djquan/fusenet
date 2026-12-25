//! The public TMDB feeds. Only a collection, a list or a person has a stable membership.

use super::{Movies, TmdbError};
use fusenet_tv::tmdb::{Group, Selection, read_group, read_search};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Source {
    Popular,
    TopRated,
    Upcoming,
    Recommendations(u32),
    Group(Group),
}

impl Movies {
    pub async fn discover(&self, source: Source, page: u32) -> Result<Selection, TmdbError> {
        let tmdb = &self.inner.tmdb;
        let (name, path) = match source {
            Source::Popular => ("Popular", "/3/movie/popular".to_owned()),
            Source::TopRated => ("Top rated", "/3/movie/top_rated".to_owned()),
            Source::Upcoming => ("Coming soon", "/3/movie/upcoming".to_owned()),
            Source::Recommendations(id) => {
                ("Recommendations", format!("/3/movie/{id}/recommendations"))
            }
            Source::Group(group) => {
                let number = page.to_string();
                let (path, query) = match group {
                    Group::Collection(id) => (format!("/3/collection/{id}"), vec![]),
                    Group::List(id) => (format!("/3/list/{id}"), vec![("page", number.as_str())]),
                    Group::Person(id) => (
                        format!("/3/person/{id}"),
                        vec![("append_to_response", "movie_credits")],
                    ),
                };
                let bytes = tmdb.browse(&path, &query).await?;
                return Ok(read_group(&bytes, group, page)?);
            }
        };
        let bytes = tmdb.browse(&path, &[("page", &page.to_string())]).await?;
        let movies = read_search(&bytes)?;
        Ok(Selection {
            name: name.to_owned(),
            more: movies.len() == 20,
            movies,
        })
    }
}
