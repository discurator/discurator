//! What a fetch that was cut off left beside its destination (#1284): it is
//! carried on from while its Transfer goes on, and gone once nothing would,
//! with the folders made for it, and nothing else is.

use std::{path::PathBuf, time::Duration};

use discurator_agent::fixtures::library;
use discurator_protocol::{Operation, Verdict};
use sqlx::PgPool;

use crate::{
    bulk_jobs::{tree, world_spooling},
    holdings::{catalogue, staged},
    mirrors::hold,
    mirrors_apart::{apart, long, nothing_left},
    support,
    transfer_spool::{Far, cancel, copy, room_for, spooled},
};

/// Every folder and file at `root` outside its trash.
fn everything(root: &std::path::Path) -> Vec<String> {
    let mut found = tree(root);
    let mut folders = vec![root.to_owned()];
    while let Some(folder) = folders.pop() {
        for entry in std::fs::read_dir(&folder).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() && !path.ends_with(".discurator-trash") {
                let name = path.strip_prefix(root).unwrap();
                found.push(format!("{}/", name.display()));
                folders.push(path);
            }
        }
    }
    found.sort();
    found
}

/// Wait until what is at `root` is `wanted`.
async fn becomes(root: &std::path::Path, wanted: &[&str]) {
    let mut found = Vec::new();
    for _ in 0..1000 {
        found = everything(root);
        if found == wanted {
            return;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert_eq!(found, wanted);
}

/// Copies whose Agent goes away half way through a file, stopped while it is
/// away: it is an older one then, which couldn't clear up after itself.
#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn a_stopped_transfer_leaves_no_part_of_a_file(pool: PgPool) {
    let _turn = support::turn().await;
    let mut world = world_spooling(&pool, "part-stopped", 2, &[], room_for(5)).await;
    let far = Far::new(&mut world).await;
    let mut parts = Vec::new();
    let mut copies = Vec::new();
    for index in [0, 1] {
        let made = copy(&mut world, index, &far).await;
        spooled(&mut world, &made, 2).await;
        copies.push(made);
    }
    for made in copies {
        let (mut target, _) = world.server.connect(&far.token).await;
        let job = target.take_job().await;
        let fetched = job.operations.iter().find_map(|operation| match operation {
            Operation::Download {
                to, transfer_file, ..
            } => Some((to, transfer_file)),
            _ => None,
        });
        let Some((to, transfer_file)) = fetched else {
            panic!("not a fetch: {job:?}")
        };
        let folder = PathBuf::from(to).parent().unwrap().to_owned();
        std::fs::create_dir_all(&folder).unwrap();
        let part = folder.join(format!(".dsc-transfer-{transfer_file}.part"));
        std::fs::write(&part, b"fLaC half").unwrap();
        parts.push(part);
        drop(target);
        cancel(&mut world, &made).await;
    }
    // Somebody else's, one of them named as if it were another Transfer's.
    let folder = parts[0].parent().unwrap();
    std::fs::write(folder.join(".dsc-transfer-999999.part"), b"not its own").unwrap();
    std::fs::write(folder.join("notes.txt"), b"mine").unwrap();
    assert!(parts.iter().all(|part| part.exists()));

    let there = far.start(&world).await;
    let artist = library::many_folder(0);
    let artist = artist.split('/').next().unwrap();
    let album = folder
        .strip_prefix(&far.root)
        .unwrap()
        .display()
        .to_string();
    becomes(
        &far.root,
        &[
            &format!("{artist}/"),
            &format!("{album}/"),
            &format!("{album}/.dsc-transfer-999999.part"),
            &format!("{album}/notes.txt"),
        ],
    )
    .await;
    there.stop().await;
    world.agent.take().unwrap().stop().await;
}

/// A file that changes in the source while a Mirror's Agent has half of it.
#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn a_mirror_keeps_no_part_of_a_file_its_source_has_no_longer(pool: PgPool) {
    const SIZE: usize = 3 << 20;
    let (mut world, mirror, mut far) = apart(&pool, "part-dropped", 64 << 20).await;
    let state = world.server.state.clone();
    let source = mirror.source.clone();
    let album = catalogue(&mut world.browser, "Field Recordings").await;
    hold(&pool, &mirror, true).await;
    let audio = long(SIZE, 1);
    world
        .rip(&staged(
            album.discs[0],
            &source,
            &[&audio],
            Verdict::Accurate,
        ))
        .await;
    world.settle().await;
    far.line.break_after(SIZE as i64 / 2);
    hold(&pool, &mirror, false).await;
    far.line.has_broken().await;
    let half: Vec<String> = tree(&mirror.root)
        .into_iter()
        .filter(|path| path.contains(".dsc-"))
        .collect();
    assert_eq!(half.len(), 1, "{half:?}");

    let gone = crate::bulk_jobs::id(&world.holdings(album.release_id).await[0]);
    world.browser.delete(&format!("/api/holdings/{gone}")).await;
    world.settle().await;
    far.line.mend();
    mirror.in_step(&state).await;
    becomes(&mirror.root, &[]).await;
    nothing_left(&world, &mirror);
    far.stop().await;
    world.agent.stop().await;
}
