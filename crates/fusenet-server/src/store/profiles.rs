//! Named copies of the release settings of a show or movie.

use super::{LibraryKind, Store, StoreError};
use rusqlite::params;

pub(crate) struct ReleaseProfile {
    pub id: i64,
    pub name: String,
}

pub(crate) enum ProfileChange {
    Save(String),
    Apply(i64),
    Delete(i64),
}

impl Store {
    pub(crate) async fn release_profiles(&self) -> Result<Vec<ReleaseProfile>, StoreError> {
        self.inner
            .readers
            .read(|conn| {
                let mut statement =
                    conn.prepare("SELECT id, name FROM release_profile ORDER BY name")?;
                let rows = statement.query_map([], |row| {
                    Ok(ReleaseProfile {
                        id: row.get(0)?,
                        name: row.get(1)?,
                    })
                })?;
                Ok(rows.collect::<Result<_, _>>()?)
            })
            .await
    }

    /// Copy directly between rows in one statement. The title's other settings stay put.
    pub(crate) async fn change_profile(
        &self,
        library: LibraryKind,
        item: i64,
        change: ProfileChange,
    ) -> Result<bool, StoreError> {
        let table = match library {
            LibraryKind::Series => "series",
            LibraryKind::Movies => "movie",
        };
        self.sql(move |conn| {
            let changed = match change {
                ProfileChange::Save(name) => conn.execute(&format!(
                    "INSERT INTO release_profile (name, resolution, upgrade) \
                     SELECT ?2, resolution, upgrade FROM {table} WHERE id = ?1 \
                      AND (SELECT COUNT(*) FROM release_profile) < 128 ON CONFLICT(name) DO NOTHING"
                ), params![item, name])?,
                ProfileChange::Apply(id) => conn.execute(&format!(
                    "UPDATE {table} SET resolution = p.resolution, upgrade = p.upgrade \
                     FROM release_profile p WHERE {table}.id = ?1 AND p.id = ?2"
                ), params![item, id])?,
                ProfileChange::Delete(id) => conn.execute(&format!(
                    "DELETE FROM release_profile WHERE id = ?2 AND EXISTS (SELECT 1 FROM {table} WHERE id = ?1)"
                ), params![item, id])?,
            };
            Ok(changed > 0)
        }).await
    }
}
