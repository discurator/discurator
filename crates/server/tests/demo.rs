//! The demo (`fixtures/demo/`, #989), which the screenshots are taken from:
//! its seed loads beside the household's, and every cover has its credit.

use std::collections::BTreeSet;
use std::path::Path;

use serde_json::Value;
use sqlx::PgPool;

#[sqlx::test]
async fn the_demo_loads_beside_the_seed_and_credits_every_cover(pool: PgPool) {
    sqlx::raw_sql(concat!(
        "SET seed.releases = 300;\n",
        include_str!("fixtures/seed.sql")
    ))
    .execute(&pool)
    .await
    .unwrap();
    let before = releases(&pool).await;
    sqlx::raw_sql(include_str!("fixtures/demo/seed.sql"))
        .execute(&pool)
        .await
        .unwrap();
    let demo: BTreeSet<String> = releases(&pool).await.difference(&before).cloned().collect();
    assert_eq!(demo.len(), 24);

    let credits: Vec<Value> =
        serde_json::from_str(include_str!("fixtures/demo/credits.json")).unwrap();
    let all = |key: &str| -> BTreeSet<String> {
        credits
            .iter()
            .map(|credit| credit[key].as_str().unwrap().to_owned())
            .collect()
    };
    assert_eq!(
        all("musicbrainz_id"),
        demo,
        "a credit for each Release, and no other"
    );

    let covers = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/demo/covers");
    let files: BTreeSet<String> = std::fs::read_dir(covers)
        .unwrap()
        .map(|file| file.unwrap().file_name().into_string().unwrap())
        .collect();
    assert_eq!(all("cover"), files, "a credit for each cover, and no other");

    // Licences that let anyone show and change the covers, commercially too.
    for licence in all("licence_url") {
        assert!(
            ["licenses/by/", "licenses/by-sa/", "publicdomain/zero/"]
                .iter()
                .any(|kind| licence.starts_with(&format!("https://creativecommons.org/{kind}"))),
            "{licence}"
        );
    }
}

/// The MusicBrainz IDs of every Release that has one.
async fn releases(pool: &PgPool) -> BTreeSet<String> {
    sqlx::query_scalar("SELECT musicbrainz_id::text FROM releases WHERE musicbrainz_id IS NOT NULL")
        .fetch_all(pool)
        .await
        .unwrap()
        .into_iter()
        .collect()
}
