//! Storing Texts: one row in `texts` per field, one in `text_variants` per
//! Variant (see the `texts` migration).
//!
//! An entity owning a text field keeps its [`TextId`] and never shares it
//! with another row. Texts are deleted by the `delete_owned_texts` trigger
//! on the owning table, so there is no `delete` here.

use std::collections::HashMap;

use sqlx::{PgConnection, PgExecutor};

use super::{Tag, Text};

/// The id of a stored Text. Internal to the server: the API shows a Text
/// inline in its owner, never by id.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, sqlx::Type)]
#[sqlx(transparent)]
pub struct TextId(i64);

/// Every tag some Variant has, in no particular order. One index probe per
/// distinct tag (`text_variants_tag`), so it costs the same however many
/// Variants there are.
pub async fn tags(db: impl PgExecutor<'_>) -> sqlx::Result<Vec<Tag>> {
    let stored = sqlx::query_scalar!(
        r#"
        WITH RECURSIVE tags (tag) AS (
            SELECT min(tag) FROM text_variants
            UNION ALL
            SELECT (SELECT min(v.tag) FROM text_variants v WHERE v.tag > tags.tag)
            FROM tags WHERE tags.tag IS NOT NULL
        )
        SELECT tag AS "tag!" FROM tags WHERE tag IS NOT NULL
        "#
    )
    .fetch_all(db)
    .await?;
    // Stored tags were checked when they were written; one the registry no
    // longer takes can't be preferred anyway.
    Ok(stored
        .iter()
        .filter_map(|tag| Tag::parse(tag).ok())
        .collect())
}

/// Store a new Text and return its id.
pub async fn insert(db: impl PgExecutor<'_>, text: &Text) -> sqlx::Result<TextId> {
    let (tags, values) = columns(text);
    sqlx::query_scalar!(
        r#"
        WITH text AS (
            INSERT INTO texts (original) VALUES ($1) RETURNING id
        ), variants AS (
            INSERT INTO text_variants (text_id, tag, value)
            SELECT text.id, v.tag, v.value
            FROM text, UNNEST($2::text[], $3::text[]) AS v (tag, value)
        )
        SELECT id AS "id!: TextId" FROM text
        "#,
        text.original(),
        &tags as &[&str],
        &values as &[&str],
    )
    .fetch_one(db)
    .await
}

/// Replace a stored Text's Original and Variants with `text`'s. Variants
/// whose tag `text` keeps are updated in place, others are added or
/// removed. `RowNotFound` if there is no such Text.
///
/// Call it inside a transaction: its first statement locks the Text, which
/// keeps a concurrent replace from mixing its Variants into this one's.
pub async fn replace(db: &mut PgConnection, id: TextId, text: &Text) -> sqlx::Result<()> {
    sqlx::query_scalar!(
        "UPDATE texts SET original = $2 WHERE id = $1 RETURNING id",
        id as TextId,
        text.original(),
    )
    .fetch_optional(&mut *db)
    .await?
    .ok_or(sqlx::Error::RowNotFound)?;

    let (tags, values) = columns(text);
    sqlx::query!(
        r#"
        WITH removed AS (
            DELETE FROM text_variants WHERE text_id = $1 AND tag <> ALL ($2::text[])
        )
        INSERT INTO text_variants (text_id, tag, value)
        SELECT $1, v.tag, v.value FROM UNNEST($2::text[], $3::text[]) AS v (tag, value)
        ON CONFLICT (text_id, tag) DO UPDATE SET value = EXCLUDED.value
        WHERE text_variants.value <> EXCLUDED.value
        "#,
        id as TextId,
        &tags as &[&str],
        &values as &[&str],
    )
    .execute(&mut *db)
    .await?;
    Ok(())
}

/// Load one Text. `RowNotFound` if there is no such Text.
pub async fn load(db: impl PgExecutor<'_>, id: TextId) -> sqlx::Result<Text> {
    load_many(db, &[id])
        .await?
        .remove(&id)
        .ok_or(sqlx::Error::RowNotFound)
}

/// Load several Texts in one query, such as every Track title of a
/// Release. Ids with no Text are missing from the map.
pub async fn load_many(
    db: impl PgExecutor<'_>,
    ids: &[TextId],
) -> sqlx::Result<HashMap<TextId, Text>> {
    let rows = sqlx::query!(
        r#"
        SELECT
            t.id AS "id!: TextId",
            t.original,
            coalesce(array_agg(v.tag ORDER BY v.tag) FILTER (WHERE v.tag IS NOT NULL), '{}')
                AS "tags!: Vec<String>",
            coalesce(array_agg(v.value ORDER BY v.tag) FILTER (WHERE v.tag IS NOT NULL), '{}')
                AS "values!: Vec<String>"
        FROM texts t
        LEFT JOIN text_variants v ON v.text_id = t.id
        WHERE t.id = ANY ($1)
        GROUP BY t.id
        "#,
        ids as &[TextId],
    )
    .fetch_all(db)
    .await?;
    rows.into_iter()
        .map(|row| {
            let text = Text::new(row.original, row.tags.iter().zip(&row.values))
                .map_err(|error| sqlx::Error::Decode(Box::new(error)))?;
            Ok((row.id, text))
        })
        .collect()
}

fn columns(text: &Text) -> (Vec<&str>, Vec<&str>) {
    text.variants()
        .map(|variant| (variant.tag().as_str(), variant.value()))
        .unzip()
}

#[cfg(test)]
mod tests {
    use sqlx::PgPool;

    use super::*;

    fn tokyo() -> Text {
        Text::new(
            "東京ラブストーリー",
            [("ja-Latn", "Tōkyō Rabu Sutōrī"), ("en", "Tokyo Love Story")],
        )
        .unwrap()
    }

    async fn variant_count(pool: &PgPool) -> i64 {
        sqlx::query_scalar("SELECT count(*) FROM text_variants")
            .fetch_one(pool)
            .await
            .unwrap()
    }

    async fn text_count(pool: &PgPool) -> i64 {
        sqlx::query_scalar("SELECT count(*) FROM texts")
            .fetch_one(pool)
            .await
            .unwrap()
    }

    #[sqlx::test(migrator = "crate::db::MIGRATOR")]
    async fn inserts_and_loads(pool: PgPool) {
        let id = insert(&pool, &tokyo()).await.unwrap();
        assert_eq!(load(&pool, id).await.unwrap(), tokyo());

        let plain = Text::original_only("Blue").unwrap();
        let plain_id = insert(&pool, &plain).await.unwrap();
        assert_ne!(plain_id, id);
        assert_eq!(load(&pool, plain_id).await.unwrap(), plain);
    }

    #[sqlx::test(migrator = "crate::db::MIGRATOR")]
    async fn loads_many_at_once(pool: PgPool) {
        let a = insert(&pool, &tokyo()).await.unwrap();
        let b = insert(&pool, &Text::original_only("Blue").unwrap())
            .await
            .unwrap();
        let missing = TextId(i64::MAX);
        let texts = load_many(&pool, &[a, b, missing]).await.unwrap();
        assert_eq!(texts.len(), 2);
        assert_eq!(texts[&a], tokyo());
        assert_eq!(texts[&b].original(), "Blue");
        assert!(load_many(&pool, &[]).await.unwrap().is_empty());
        assert!(matches!(
            load(&pool, missing).await,
            Err(sqlx::Error::RowNotFound)
        ));
    }

    #[sqlx::test(migrator = "crate::db::MIGRATOR")]
    async fn replaces_the_original_and_variants(pool: PgPool) {
        let id = insert(&pool, &tokyo()).await.unwrap();
        let other = insert(&pool, &tokyo()).await.unwrap();
        let updated = Text::new(
            "東京ラブストーリー（完全版）",
            [
                ("ja-Latn", "Tōkyō Rabu Sutōrī (Kanzenban)"),
                ("ja-Kana", "トウキョウラブストーリー"),
            ],
        )
        .unwrap();

        let mut tx = pool.begin().await.unwrap();
        replace(&mut tx, id, &updated).await.unwrap();
        tx.commit().await.unwrap();

        assert_eq!(load(&pool, id).await.unwrap(), updated);
        // Other texts' Variants with the same tags are untouched.
        assert_eq!(load(&pool, other).await.unwrap(), tokyo());

        let mut conn = pool.acquire().await.unwrap();
        let bare = Text::original_only("Tokyo").unwrap();
        replace(&mut conn, id, &bare).await.unwrap();
        assert_eq!(load(&pool, id).await.unwrap(), bare);
        assert_eq!(variant_count(&pool).await, 2);
    }

    #[sqlx::test(migrator = "crate::db::MIGRATOR")]
    async fn replacing_a_missing_text_is_not_found(pool: PgPool) {
        let mut conn = pool.acquire().await.unwrap();
        let result = replace(&mut conn, TextId(42), &tokyo()).await;
        assert!(matches!(result, Err(sqlx::Error::RowNotFound)));
        assert_eq!(variant_count(&pool).await, 0);
    }

    #[sqlx::test(migrator = "crate::db::MIGRATOR")]
    async fn the_schema_allows_one_variant_per_tag(pool: PgPool) {
        let id = insert(&pool, &tokyo()).await.unwrap();
        let error = sqlx::query("INSERT INTO text_variants VALUES ($1, 'en', 'Tokyo')")
            .bind(id)
            .execute(&pool)
            .await
            .unwrap_err();
        assert!(error.as_database_error().unwrap().is_unique_violation());
    }

    #[sqlx::test(migrator = "crate::db::MIGRATOR")]
    async fn the_schema_rejects_what_is_plainly_not_a_canonical_tag(pool: PgPool) {
        let id = insert(&pool, &Text::original_only("東京").unwrap())
            .await
            .unwrap();
        for tag in [
            "ja-latn", "JA", "ja_Latn", "ja-Latn-", "x-romaji", "", "japanese",
        ] {
            let error = sqlx::query("INSERT INTO text_variants VALUES ($1, $2, 'Tokyo')")
                .bind(id)
                .bind(tag)
                .execute(&pool)
                .await
                .unwrap_err();
            assert!(
                error.as_database_error().unwrap().is_check_violation(),
                "{tag:?}: {error}"
            );
        }
        for tag in [
            "ja-Latn",
            "en",
            "und-Latn",
            "zh-Hant-TW",
            "es-419",
            "ja-Latn-hepburn",
        ] {
            sqlx::query("INSERT INTO text_variants VALUES ($1, $2, 'Tokyo')")
                .bind(id)
                .bind(tag)
                .execute(&pool)
                .await
                .unwrap_or_else(|error| panic!("{tag:?}: {error}"));
        }
    }

    /// A stand-in for an entity with two text fields, one optional.
    async fn create_owner_table(pool: &PgPool) {
        for statement in [
            "CREATE TABLE widgets (
                id int PRIMARY KEY,
                name_id bigint NOT NULL UNIQUE REFERENCES texts,
                subtitle_id bigint UNIQUE REFERENCES texts
            )",
            "CREATE TRIGGER widgets_delete_texts
                AFTER DELETE OR UPDATE OF name_id, subtitle_id ON widgets
                FOR EACH ROW EXECUTE FUNCTION delete_owned_texts('name_id', 'subtitle_id')",
        ] {
            sqlx::query(statement).execute(pool).await.unwrap();
        }
    }

    #[sqlx::test(migrator = "crate::db::MIGRATOR")]
    async fn deleting_the_owner_deletes_its_texts(pool: PgPool) {
        create_owner_table(&pool).await;
        let name = insert(&pool, &tokyo()).await.unwrap();
        let subtitle = insert(&pool, &tokyo()).await.unwrap();
        let other = insert(&pool, &tokyo()).await.unwrap();
        sqlx::query("INSERT INTO widgets VALUES (1, $1, $2), (2, $3, NULL)")
            .bind(name)
            .bind(subtitle)
            .bind(other)
            .execute(&pool)
            .await
            .unwrap();

        sqlx::query("DELETE FROM widgets WHERE id = 1")
            .execute(&pool)
            .await
            .unwrap();
        let left = load_many(&pool, &[name, subtitle, other]).await.unwrap();
        assert_eq!(left.keys().collect::<Vec<_>>(), [&other]);
        assert_eq!(variant_count(&pool).await, 2);

        // A NULL optional field is fine.
        sqlx::query("DELETE FROM widgets")
            .execute(&pool)
            .await
            .unwrap();
        assert_eq!(text_count(&pool).await, 0);
    }

    #[sqlx::test(migrator = "crate::db::MIGRATOR")]
    async fn pointing_the_owner_at_a_new_text_deletes_the_old_one(pool: PgPool) {
        create_owner_table(&pool).await;
        let old = insert(&pool, &tokyo()).await.unwrap();
        let new = insert(&pool, &tokyo()).await.unwrap();
        let subtitle = insert(&pool, &tokyo()).await.unwrap();
        sqlx::query("INSERT INTO widgets VALUES (1, $1, $2)")
            .bind(old)
            .bind(subtitle)
            .execute(&pool)
            .await
            .unwrap();

        sqlx::query("UPDATE widgets SET name_id = $1")
            .bind(new)
            .execute(&pool)
            .await
            .unwrap();
        let left = load_many(&pool, &[old, new, subtitle]).await.unwrap();
        assert!(!left.contains_key(&old));
        assert!(left.contains_key(&new) && left.contains_key(&subtitle));

        // Clearing an optional field deletes its text too.
        sqlx::query("UPDATE widgets SET subtitle_id = NULL")
            .execute(&pool)
            .await
            .unwrap();
        assert_eq!(text_count(&pool).await, 1);
    }

    #[sqlx::test(migrator = "crate::db::MIGRATOR")]
    async fn a_text_still_owned_cannot_be_deleted(pool: PgPool) {
        create_owner_table(&pool).await;
        let name = insert(&pool, &tokyo()).await.unwrap();
        sqlx::query("INSERT INTO widgets VALUES (1, $1, NULL)")
            .bind(name)
            .execute(&pool)
            .await
            .unwrap();
        let error = sqlx::query("DELETE FROM texts WHERE id = $1")
            .bind(name)
            .execute(&pool)
            .await
            .unwrap_err();
        assert!(
            error
                .as_database_error()
                .unwrap()
                .is_foreign_key_violation()
        );
    }

    #[sqlx::test(migrator = "crate::db::MIGRATOR")]
    async fn the_trigger_rejects_a_misspelt_column(pool: PgPool) {
        create_owner_table(&pool).await;
        sqlx::query(
            "CREATE TRIGGER widgets_typo AFTER DELETE ON widgets
                FOR EACH ROW EXECUTE FUNCTION delete_owned_texts('nmae_id')",
        )
        .execute(&pool)
        .await
        .unwrap();
        let name = insert(&pool, &tokyo()).await.unwrap();
        sqlx::query("INSERT INTO widgets VALUES (1, $1, NULL)")
            .bind(name)
            .execute(&pool)
            .await
            .unwrap();
        let error = sqlx::query("DELETE FROM widgets")
            .execute(&pool)
            .await
            .unwrap_err();
        assert!(
            error.to_string().contains("widgets has no column nmae_id"),
            "{error}"
        );
    }
}
