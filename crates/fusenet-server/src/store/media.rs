//! The larger metadata fields stay out of list and poll queries.

use std::collections::HashSet;

use fusenet_tv::{tmdb, tvmaze};
use rusqlite::{OptionalExtension, types::Type};
use serde::de::DeserializeOwned;

use super::{LibraryKind, Store, StoreError};
use crate::domain::{MovieId, SeriesId};

impl Store {
    pub(crate) async fn movie_details(&self, id: MovieId) -> Result<tmdb::Details, StoreError> {
        self.details("SELECT details FROM movie WHERE id = ?1", id.get())
            .await
    }

    pub(crate) async fn series_details(&self, id: SeriesId) -> Result<tvmaze::Details, StoreError> {
        self.details("SELECT details FROM series WHERE id = ?1", id.get())
            .await
    }

    async fn details<D: DeserializeOwned + Default + Send + 'static>(
        &self,
        sql: &'static str,
        id: i64,
    ) -> Result<D, StoreError> {
        self.inner
            .readers
            .read(move |conn| {
                let json: Option<String> = conn
                    .query_row(sql, [id], |row| row.get(0))
                    .optional()?
                    .flatten();
                Ok(json
                    .as_deref()
                    .map(serde_json::from_str)
                    .transpose()
                    .map_err(|error| {
                        rusqlite::Error::FromSqlConversionFailure(0, Type::Text, Box::new(error))
                    })?
                    .unwrap_or_default())
            })
            .await
    }

    pub(crate) async fn with_posters(&self, kind: LibraryKind) -> Result<HashSet<i64>, StoreError> {
        self.inner
            .readers
            .read(move |conn| {
                let table = match kind {
                    LibraryKind::Series => "series",
                    LibraryKind::Movies => "movie",
                };
                let mut query = conn.prepare(&format!(
                    "SELECT id FROM {table} WHERE json_extract(details,'$.poster') IS NOT NULL"
                ))?;
                Ok(query
                    .query_map([], |row| row.get(0))?
                    .collect::<Result<_, _>>()?)
            })
            .await
    }
}
