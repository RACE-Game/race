use borsh::{BorshDeserialize, BorshSerialize};

#[cfg(feature = "serde")]
use serde::{Deserialize, Serialize};
use rs_merkle::{algorithms::Sha256, Hasher};
use race_api::effect::EmitBridgeEvent;
use crate::dispatch_event::DispatchEvent;
use crate::game_spec::GameSpec;
use crate::versions::Versions;
use std::collections::HashMap;
use std::sync::Arc;
use crate::error::Error;

/// Copy-on-write storage for subgame checkpoints.
///
/// The map itself is cloned shallowly when the parent [`VersionedData`] is
/// cloned. Subgame states are only deep-cloned when a particular subgame is
/// replaced or deserialized.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SubGameData(pub HashMap<usize, Arc<VersionedData>>);

impl BorshSerialize for SubGameData {
    fn serialize<W: std::io::Write>(&self, writer: &mut W) -> std::io::Result<()> {
        let owned: HashMap<usize, VersionedData> = self
            .0
            .iter()
            .map(|(id, versioned_data)| (*id, (**versioned_data).clone()))
            .collect();
        BorshSerialize::serialize(&owned, writer)
    }
}

impl BorshDeserialize for SubGameData {
    fn deserialize_reader<R: std::io::Read>(reader: &mut R) -> std::io::Result<Self> {
        let owned = HashMap::<usize, VersionedData>::deserialize_reader(reader)?;
        Ok(Self(
            owned
                .into_iter()
                .map(|(id, versioned_data)| (id, Arc::new(versioned_data)))
                .collect(),
        ))
    }
}

#[cfg(feature = "serde")]
impl Serialize for SubGameData {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: serde::Serializer,
    {
        let owned: HashMap<usize, VersionedData> = self
            .0
            .iter()
            .map(|(id, versioned_data)| (*id, (**versioned_data).clone()))
            .collect();
        serde::Serialize::serialize(&owned, serializer)
    }
}

#[cfg(feature = "serde")]
impl<'de> Deserialize<'de> for SubGameData {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        let owned =
            <HashMap<usize, VersionedData> as serde::Deserialize>::deserialize(deserializer)?;
        Ok(Self(
            owned
                .into_iter()
                .map(|(id, versioned_data)| (id, Arc::new(versioned_data)))
                .collect(),
        ))
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, BorshSerialize, BorshDeserialize)]
#[cfg_attr(feature = "serde", derive(Serialize, Deserialize))]
pub struct VersionedData {
    pub game_spec: GameSpec,
    pub versions: Versions,
    pub sub_data: SubGameData,
    pub handler_state: Vec<u8>,
    pub dispatch: Option<DispatchEvent>,
    pub bridge_events: Vec<EmitBridgeEvent>,
}

impl VersionedData {
    pub fn new(game_spec: GameSpec, versions: Versions, handler_state: Vec<u8>) -> Self {

        Self {
            handler_state,
            game_spec,
            versions,
            ..Default::default()
        }
    }

    /// Set the state and bump the settle version.
    /// Return the updated versions.
    pub fn set_state_and_bump_version(&mut self, handler_state: Vec<u8>) {
        self.handler_state = handler_state;
        self.versions.settle_version += 1;
    }

    pub fn clear_future_events(&mut self) {
        self.dispatch = None;
        self.bridge_events.clear();
    }

    pub fn sha(&self) -> Vec<u8> {
        let bs = borsh::to_vec(self).expect("Failed to serialize VersionedData");
        Sha256::hash(&bs).into()
    }

    pub fn init_sub_data(&mut self, versioned_data: VersionedData) -> Result<(), Error> {
        match self.sub_data.0.entry(versioned_data.game_spec.game_id) {
            std::collections::hash_map::Entry::Occupied(_) => {
                return Err(Error::CheckpointAlreadyExists);
            }
            std::collections::hash_map::Entry::Vacant(v) => {
                v.insert(Arc::new(versioned_data));
                Ok(())
            }
        }
    }

    pub fn list_sub_data(&self) -> Vec<&VersionedData> {
        self.sub_data.0.values().map(|vd| vd.as_ref()).collect()
    }

    pub fn list_sub_data_mut(&mut self) -> Vec<&mut VersionedData> {
        self.sub_data.0.values_mut().map(Arc::make_mut).collect()
    }

    pub fn update_sub_data(&mut self, versioned_data: VersionedData) -> Result<(), Error> {
        if let Some(old) = self.sub_data.0.get_mut(&versioned_data.game_spec.game_id) {
            *old = Arc::new(versioned_data);
            Ok(())
        } else {
            Err(Error::MissingCheckpoint)
        }
    }

    pub fn set_dispatch(
        &mut self,
        dispatch: Option<DispatchEvent>,
    ) {
        self.dispatch = dispatch;
    }

    pub fn set_bridge_events(
        &mut self,
        bridge_events: Vec<EmitBridgeEvent>,
    ) {
        self.bridge_events = bridge_events;
    }

    pub fn append_bridge_events(
        &mut self,
        bridge_events: Vec<EmitBridgeEvent>,
    ) {
        self.bridge_events.extend(bridge_events);
    }

    pub fn ack_bridge_events(&mut self, game_id: usize) {
        self.bridge_events.retain(|event| event.dest != game_id);
    }

    pub(crate) fn append_to_merkle_tree_leaves(&self, leaves: &mut Vec<[u8; 32]>) {
        let sha = self.sha();
        leaves.push(sha.try_into().expect("Failed to parse the sha vector"));
        for sub in self.sub_data.0.values() {
            sub.append_to_merkle_tree_leaves(leaves);
        }
    }
}
