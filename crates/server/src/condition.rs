//! Conditions: how worn a Disc or a sleeve is, on the Discogs grading scale.
//!
//! The scale is fixed (Discogs doesn't let accounts change it), so it is an
//! enum here and in PostgreSQL rather than a list of options fetched from
//! Discogs. Values are spelled as Discogs abbreviates them (`"VG+"`); the
//! Discogs sync (#41) maps them to the long forms its fields hold, such as
//! "Very Good Plus (VG+)". `null` (Rust's `None`) means not graded.

use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

/// A grade on the Discogs scale, worst to best: Poor, Fair, Good, Good
/// Plus, Very Good, Very Good Plus, Near Mint, Mint. A worse grade is
/// less than a better one, here and in the database.
#[derive(
    Debug,
    Clone,
    Copy,
    PartialEq,
    Eq,
    PartialOrd,
    Ord,
    Hash,
    Serialize,
    Deserialize,
    ToSchema,
    sqlx::Type,
)]
#[sqlx(type_name = "condition")]
#[schema(example = "VG+")]
pub enum Condition {
    #[serde(rename = "P")]
    #[sqlx(rename = "P")]
    Poor,
    #[serde(rename = "F")]
    #[sqlx(rename = "F")]
    Fair,
    #[serde(rename = "G")]
    #[sqlx(rename = "G")]
    Good,
    #[serde(rename = "G+")]
    #[sqlx(rename = "G+")]
    GoodPlus,
    #[serde(rename = "VG")]
    #[sqlx(rename = "VG")]
    VeryGood,
    #[serde(rename = "VG+")]
    #[sqlx(rename = "VG+")]
    VeryGoodPlus,
    #[serde(rename = "NM")]
    #[sqlx(rename = "NM")]
    NearMint,
    #[serde(rename = "M")]
    #[sqlx(rename = "M")]
    Mint,
}

impl Condition {
    /// The worst of `conditions`, or `None` (not graded) if any of them
    /// isn't graded, or there are none: something only partly graded
    /// shows as not graded, so it stands out as still to grade.
    pub fn worst(conditions: impl IntoIterator<Item = Option<Self>>) -> Option<Self> {
        conditions
            .into_iter()
            .collect::<Option<Vec<_>>>()?
            .into_iter()
            .min()
    }
}

/// A sleeve's condition: a grade on the Discogs scale, or one of the two
/// non-grades Discogs' Sleeve Condition field also has. `Generic` is a
/// sleeve that isn't the one it was published in (a replacement jewel
/// case), `No Cover` none at all. The grades are ordered as [`Condition`]'s
/// are; the non-grades come after them but aren't better.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, ToSchema, sqlx::Type)]
#[sqlx(type_name = "sleeve_condition")]
#[schema(example = "NM")]
pub enum SleeveCondition {
    #[serde(rename = "P")]
    #[sqlx(rename = "P")]
    Poor,
    #[serde(rename = "F")]
    #[sqlx(rename = "F")]
    Fair,
    #[serde(rename = "G")]
    #[sqlx(rename = "G")]
    Good,
    #[serde(rename = "G+")]
    #[sqlx(rename = "G+")]
    GoodPlus,
    #[serde(rename = "VG")]
    #[sqlx(rename = "VG")]
    VeryGood,
    #[serde(rename = "VG+")]
    #[sqlx(rename = "VG+")]
    VeryGoodPlus,
    #[serde(rename = "NM")]
    #[sqlx(rename = "NM")]
    NearMint,
    #[serde(rename = "M")]
    #[sqlx(rename = "M")]
    Mint,
    #[serde(rename = "Generic")]
    #[sqlx(rename = "Generic")]
    Generic,
    #[serde(rename = "No Cover")]
    #[sqlx(rename = "No Cover")]
    NoCover,
}

impl SleeveCondition {
    /// The grade, unless it is `Generic` or `No Cover`.
    pub fn grade(self) -> Option<Condition> {
        Some(match self {
            Self::Poor => Condition::Poor,
            Self::Fair => Condition::Fair,
            Self::Good => Condition::Good,
            Self::GoodPlus => Condition::GoodPlus,
            Self::VeryGood => Condition::VeryGood,
            Self::VeryGoodPlus => Condition::VeryGoodPlus,
            Self::NearMint => Condition::NearMint,
            Self::Mint => Condition::Mint,
            Self::Generic | Self::NoCover => return None,
        })
    }
}

impl From<Condition> for SleeveCondition {
    fn from(grade: Condition) -> Self {
        match grade {
            Condition::Poor => Self::Poor,
            Condition::Fair => Self::Fair,
            Condition::Good => Self::Good,
            Condition::GoodPlus => Self::GoodPlus,
            Condition::VeryGood => Self::VeryGood,
            Condition::VeryGoodPlus => Self::VeryGoodPlus,
            Condition::NearMint => Self::NearMint,
            Condition::Mint => Self::Mint,
        }
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    const SCALE: [(Condition, &str); 8] = [
        (Condition::Poor, "P"),
        (Condition::Fair, "F"),
        (Condition::Good, "G"),
        (Condition::GoodPlus, "G+"),
        (Condition::VeryGood, "VG"),
        (Condition::VeryGoodPlus, "VG+"),
        (Condition::NearMint, "NM"),
        (Condition::Mint, "M"),
    ];

    #[test]
    fn grades_are_spelled_as_discogs_abbreviates_them() {
        for (grade, name) in SCALE {
            assert_eq!(serde_json::to_value(grade).unwrap(), json!(name));
            assert_eq!(
                serde_json::from_value::<Condition>(json!(name)).unwrap(),
                grade
            );
            let sleeve = SleeveCondition::from(grade);
            assert_eq!(serde_json::to_value(sleeve).unwrap(), json!(name));
            assert_eq!(sleeve.grade(), Some(grade));
        }
        for bad in ["vg+", "Very Good Plus (VG+)", "M-", "", "Generic"] {
            assert!(
                serde_json::from_value::<Condition>(json!(bad)).is_err(),
                "{bad:?}"
            );
        }
        for (sleeve, name) in [
            (SleeveCondition::Generic, "Generic"),
            (SleeveCondition::NoCover, "No Cover"),
        ] {
            assert_eq!(serde_json::to_value(sleeve).unwrap(), json!(name));
            assert_eq!(
                serde_json::from_value::<SleeveCondition>(json!(name)).unwrap(),
                sleeve
            );
            assert_eq!(sleeve.grade(), None);
        }
    }

    #[test]
    fn grades_order_worst_to_best() {
        let grades: Vec<Condition> = SCALE.iter().map(|(grade, _)| *grade).collect();
        let mut sorted = grades.clone();
        sorted.sort();
        assert_eq!(sorted, grades);
        assert!(Condition::VeryGood < Condition::VeryGoodPlus);
        assert!(Condition::NearMint < Condition::Mint);
    }

    #[test]
    fn the_worst_is_not_graded_while_any_is_not() {
        use Condition::*;
        assert_eq!(
            Condition::worst([Some(NearMint), Some(Mint), Some(VeryGood)]),
            Some(VeryGood)
        );
        assert_eq!(Condition::worst([Some(Mint)]), Some(Mint));
        assert_eq!(Condition::worst([Some(NearMint), None]), None);
        assert_eq!(Condition::worst([None, Some(Poor)]), None);
        assert_eq!(Condition::worst([None, None]), None);
        assert_eq!(Condition::worst([]), None);
    }
}
