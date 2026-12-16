//! Canonical domain primitives. Keep this crate independent from persistence,
//! HTTP, filesystem, and device protocol implementations.

use serde::{Deserialize, Serialize};
use uuid::Uuid;

/// Stable OpenTunes identity; never use an Apple-native persistent ID here.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct EntityId(Uuid);

impl EntityId {
    pub fn new() -> Self {
        Self(Uuid::new_v4())
    }
    pub const fn from_uuid(value: Uuid) -> Self {
        Self(value)
    }
    pub const fn as_uuid(&self) -> &Uuid {
        &self.0
    }
}
impl Default for EntityId {
    fn default() -> Self {
        Self::new()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct DeviceId(pub Uuid);
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct ArtistId(pub EntityId);
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct AlbumId(pub EntityId);
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct TrackId(pub EntityId);
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct PlaylistId(pub EntityId);

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ArtistCredit {
    pub artist_id: ArtistId,
    pub position: u32,
    pub credited_as: Option<String>,
    pub role: ArtistCreditRole,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ArtistCreditRole {
    Primary,
    Featured,
    VariousArtists,
    Conductor,
    Performer,
    Remixer,
    Other,
}
/// Album and track credits are intentionally different domain types.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AlbumArtistCredit(pub ArtistCredit);
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TrackArtistCredit(pub ArtistCredit);

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn entity_ids_are_unique() {
        assert_ne!(EntityId::new(), EntityId::new());
    }
    #[test]
    fn credit_roles_have_distinct_types() {
        let credit = ArtistCredit {
            artist_id: ArtistId(EntityId::new()),
            position: 0,
            credited_as: None,
            role: ArtistCreditRole::Primary,
        };
        let _: AlbumArtistCredit = AlbumArtistCredit(credit.clone());
        let _: TrackArtistCredit = TrackArtistCredit(credit);
    }
}
