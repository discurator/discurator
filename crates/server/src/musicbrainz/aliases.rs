//! Variants offered for an Artist's name from its MusicBrainz artist's
//! aliases.
//!
//! An Artist made from MusicBrainz gets its primary aliases as Variants
//! when it is created ([`super::mapping`]). After that it is its own:
//! nothing of MusicBrainz's is written to it by itself. Instead, an Artist
//! linked to MusicBrainz can be offered the Variants its aliases make
//! ([`super::mapping::alias_variants`]: one per tag, names the artist goes
//! by in a locale), and the User accepts the ones they want with
//! `POST /api/artists/{id}/variants`.
//!
//! Offers are worked out when asked for, from a fresh lookup, and not
//! stored: there is nothing to accept later but what the User sends back.
//! An alias the Artist has already, as its Original or as the Variant of
//! the same tag (whoever added it), isn't offered again, and is listed as
//! skipped instead. One whose tag the Artist has with another value is
//! offered with that value as `current`, which accepting it replaces.

use serde::Serialize;
use utoipa::ToSchema;
use uuid::Uuid;

use super::{mapping, model};
use crate::{artists::Artist, text::Tag};

/// The Variants MusicBrainz's aliases offer for an Artist's name.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
pub struct ArtistVariantOffers {
    /// The MusicBrainz artist the Artist is linked to.
    pub musicbrainz_id: Uuid,
    /// What the Artist doesn't have yet, by tag. Accept any of them by
    /// sending them to `POST /api/artists/{id}/variants`.
    pub offers: Vec<VariantOffer>,
    /// Aliases that aren't offered, since the Artist has them already, by
    /// tag.
    pub skipped: Vec<SkippedVariant>,
    /// What people should know, such as MusicBrainz having merged the
    /// artist into another.
    pub warnings: Vec<String>,
}

/// A Variant offered for a name.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
pub struct VariantOffer {
    pub tag: Tag,
    pub value: String,
    /// Whether it is the source's main name in its language (MusicBrainz's
    /// primary alias for the locale), rather than one of several.
    pub primary: bool,
    /// The Artist's Variant of the same tag, which accepting this replaces;
    /// `null` when it has none.
    pub current: Option<String>,
}

/// An alias that wasn't offered, and why.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
pub struct SkippedVariant {
    pub tag: Tag,
    pub value: String,
    pub reason: SkipReason,
}

/// Why an alias wasn't offered.
///
/// Named `VariantSkipReason` in the OpenAPI document: the image import has
/// a `SkipReason` of its own, and two schemas of one name would leave only
/// one of them in the document.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, ToSchema)]
#[serde(rename_all = "snake_case")]
#[schema(as = VariantSkipReason)]
pub enum SkipReason {
    /// It is the name's Original.
    Original,
    /// The name has it as its Variant of that tag already.
    Present,
}

/// What `found` (the MusicBrainz artist `linked` was looked up by) offers
/// `artist`.
pub fn offers(artist: &Artist, linked: Uuid, found: &model::Artist) -> ArtistVariantOffers {
    let mut warnings = Vec::new();
    if found.id != linked {
        warnings.push(format!(
            "MusicBrainz has merged artist {linked} into {}: the Artist is still linked to \
             {linked}",
            found.id
        ));
    }
    let mut offers = Vec::new();
    let mut skipped = Vec::new();
    for alias in mapping::alias_variants(found) {
        let current = artist
            .name
            .variant(&alias.tag)
            .map(|variant| variant.value());
        let reason = if alias.value == artist.name.original() {
            Some(SkipReason::Original)
        } else if current == Some(alias.value.as_str()) {
            Some(SkipReason::Present)
        } else {
            None
        };
        match reason {
            Some(reason) => skipped.push(SkippedVariant {
                tag: alias.tag,
                value: alias.value,
                reason,
            }),
            None => offers.push(VariantOffer {
                current: current.map(str::to_owned),
                tag: alias.tag,
                value: alias.value,
                primary: alias.primary,
            }),
        }
    }
    ArtistVariantOffers {
        musicbrainz_id: linked,
        offers,
        skipped,
        warnings,
    }
}
