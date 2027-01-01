//! Which of a Release's Tracks is which of a source's, on one Medium, for
//! pulling Variants onto the Tracks they belong to.
//!
//! The tracklist itself is pulled by position (see the module docs of
//! [`super`]), so after a tracklist pull the two line up. But a Release
//! whose tracklist is its own, typed in or from another source, can have
//! more or fewer Tracks than the source, or have them in another order, and
//! a Variant on the wrong Track is worse than none. So Tracks are matched
//! on what they are, each to at most one:
//!
//! 1. in the same position, with the same title;
//! 2. anywhere on the Medium, with the same title, when no other unmatched
//!    Track on either side has it;
//! 3. in the same position, when both lengths are known and within
//!    [`LENGTH_TOLERANCE_MS`] of each other (a title edited by hand).
//!
//! Titles compare by their Originals, loosely: compatibility forms folded
//! (NFKC), case ignored, and only letters and digits counted, so
//! `Hymne à l'amour 〜愛のアンセム〜` is `Hymne À L'Amour ~愛のアンセム~`.
//! What matches nothing is left alone and reported.

use unicode_normalization::UnicodeNormalization;

/// How far apart two lengths may be for Tracks in the same place to match
/// by length: sources round them differently (MusicBrainz to the
/// millisecond, Discogs to the second, some to the CD frame).
pub const LENGTH_TOLERANCE_MS: i64 = 3_000;

/// What matching needs to know of a Track.
#[derive(Debug, Clone, Copy)]
pub struct Track<'a> {
    pub position: i64,
    /// Its Original.
    pub title: &'a str,
    pub length_ms: Option<i64>,
}

/// How one Medium's Tracks match.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Matched {
    /// `(ours, theirs)` by position, in our order.
    pub pairs: Vec<(i64, i64)>,
    /// Our positions that match none of theirs, in order.
    pub ours: Vec<i64>,
    /// Their positions that match none of ours, in order.
    pub theirs: Vec<i64>,
}

/// A title as it is compared.
fn key(title: &str) -> String {
    title
        .nfkc()
        .flat_map(char::to_lowercase)
        .filter(|c| c.is_alphanumeric())
        .collect()
}

/// Match `ours` to `theirs` (see the module docs).
pub fn tracks(ours: &[Track<'_>], theirs: &[Track<'_>]) -> Matched {
    let our_keys: Vec<String> = ours.iter().map(|track| key(track.title)).collect();
    let their_keys: Vec<String> = theirs.iter().map(|track| key(track.title)).collect();
    // Their index matched to each of ours.
    let mut matched: Vec<Option<usize>> = vec![None; ours.len()];
    let mut used = vec![false; theirs.len()];
    // Their index in the same place as each of ours.
    let in_place: Vec<Option<usize>> = ours
        .iter()
        .map(|ours| {
            theirs
                .iter()
                .position(|theirs| theirs.position == ours.position)
        })
        .collect();

    // 1. Same place, same title.
    for index in 0..ours.len() {
        if let Some(other) = in_place[index]
            && !our_keys[index].is_empty()
            && our_keys[index] == their_keys[other]
        {
            matched[index] = Some(other);
            used[other] = true;
        }
    }
    // 2. Same title, the only one left with it on each side.
    for index in 0..ours.len() {
        let title = &our_keys[index];
        if matched[index].is_some() || title.is_empty() {
            continue;
        }
        let ours_with_it = (0..ours.len())
            .filter(|&other| matched[other].is_none() && our_keys[other] == *title)
            .count();
        let theirs_with_it: Vec<usize> = (0..theirs.len())
            .filter(|&other| !used[other] && their_keys[other] == *title)
            .collect();
        if let ([other], 1) = (theirs_with_it.as_slice(), ours_with_it) {
            matched[index] = Some(*other);
            used[*other] = true;
        }
    }
    // 3. Same place, about as long.
    for index in 0..ours.len() {
        if matched[index].is_none()
            && let Some(other) = in_place[index]
            && !used[other]
            && let (Some(a), Some(b)) = (ours[index].length_ms, theirs[other].length_ms)
            && (a - b).abs() <= LENGTH_TOLERANCE_MS
        {
            matched[index] = Some(other);
            used[other] = true;
        }
    }

    let mut result = Matched::default();
    for (track, other) in ours.iter().zip(&matched) {
        match other {
            Some(other) => result.pairs.push((track.position, theirs[*other].position)),
            None => result.ours.push(track.position),
        }
    }
    result.theirs = theirs
        .iter()
        .zip(&used)
        .filter(|(_, used)| !**used)
        .map(|(track, _)| track.position)
        .collect();
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    fn track(position: i64, title: &str, length_ms: Option<i64>) -> Track<'_> {
        Track {
            position,
            title,
            length_ms,
        }
    }

    /// Tracks titled `titles`, in order, without lengths.
    fn titled<'a>(titles: &[&'a str]) -> Vec<Track<'a>> {
        titles
            .iter()
            .zip(1..)
            .map(|(title, position)| track(position, title, None))
            .collect()
    }

    #[test]
    fn the_same_tracklist_matches_in_place() {
        let tracks = titled(&["あなた", "初恋", "誓い"]);
        assert_eq!(
            super::tracks(&tracks, &tracks),
            Matched {
                pairs: vec![(1, 1), (2, 2), (3, 3)],
                ..Matched::default()
            }
        );
    }

    #[test]
    fn titles_compare_loosely() {
        let ours = titled(&[
            "Hymne à l'amour 〜愛のアンセム〜",
            "ＨＥＡＲＴ ＳＴＡＴＩＯＮ",
        ]);
        let theirs = titled(&["Hymne À L’Amour ~愛のアンセム~", "Heart Station"]);
        assert_eq!(super::tracks(&ours, &theirs).pairs, [(1, 1), (2, 2)]);
    }

    #[test]
    fn a_track_inserted_or_moved_is_found_by_title() {
        // Theirs has a bonus track first, and 誓い before 初恋.
        let ours = titled(&["あなた", "初恋", "誓い"]);
        let theirs = titled(&["Intro", "あなた", "誓い", "初恋"]);
        assert_eq!(
            super::tracks(&ours, &theirs),
            Matched {
                pairs: vec![(1, 2), (2, 4), (3, 3)],
                ours: vec![],
                theirs: vec![1],
            }
        );
    }

    #[test]
    fn a_title_on_several_tracks_is_ambiguous() {
        let ours = titled(&["Interlude", "あなた", "Interlude"]);
        let theirs = titled(&["あなた", "Interlude", "Bonus", "Interlude"]);
        assert_eq!(
            super::tracks(&ours, &theirs),
            Matched {
                pairs: vec![(2, 1)],
                ours: vec![1, 3],
                theirs: vec![2, 3, 4],
            }
        );
        // Once one is in place, the other is the only one left.
        let theirs = titled(&["あなた", "Interlude", "Interlude"]);
        assert_eq!(
            super::tracks(&ours, &theirs).pairs,
            [(1, 2), (2, 1), (3, 3)]
        );
    }

    #[test]
    fn a_retitled_track_matches_in_place_by_length() {
        let ours = [
            track(1, "Anata (edit)", Some(200_000)),
            track(2, "Something else", Some(100_000)),
            track(3, "No length", None),
        ];
        let theirs = [
            track(1, "あなた", Some(201_500)),
            track(2, "初恋", Some(250_000)),
            track(3, "誓い", Some(180_000)),
        ];
        assert_eq!(
            super::tracks(&ours, &theirs),
            Matched {
                pairs: vec![(1, 1)],
                ours: vec![2, 3],
                theirs: vec![2, 3],
            }
        );
    }

    #[test]
    fn titles_of_only_punctuation_never_match_by_title() {
        let ours = titled(&["…", "あなた"]);
        let theirs = titled(&["あなた", "…"]);
        assert_eq!(
            super::tracks(&ours, &theirs),
            Matched {
                pairs: vec![(2, 1)],
                ours: vec![1],
                theirs: vec![2],
            }
        );
    }
}
