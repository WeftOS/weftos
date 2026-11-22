//! Sensor and producer metadata: class, native period, common-cause tags and their trust.
//!
//! There is no producer allowlist (signed transport is the control). A producer that was never
//! registered is simply untagged, so it shares the untagged group.

use core::time::Duration;
use std::collections::BTreeMap;

use crate::error::{GroupError, RegistryError};
use crate::group::{IndependenceMap, ItemTags, TagTrust};
use crate::ids::{ProducerId, SensorClass, SensorId};

/// What the tracker needs to know about one sensor.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SensorSpec {
    id: SensorId,
    class: SensorClass,
    native_period: Option<Duration>,
    tags: ItemTags,
}

impl SensorSpec {
    /// A spec with the given id and class, no native period and no tags.
    #[must_use]
    pub fn new(id: SensorId, class: SensorClass) -> Self {
        Self {
            id,
            class,
            native_period: None,
            tags: ItemTags::untagged(),
        }
    }

    /// Declares the sensor's native sampling period.
    #[must_use]
    pub fn with_native_period(mut self, period: Duration) -> Self {
        self.native_period = Some(period);
        self
    }

    /// Sets the descriptor tags and how far they are trusted.
    ///
    /// # Errors
    /// Returns [`GroupError`] for a malformed `common-cause:` tag.
    pub fn with_tags<S: AsRef<str>>(
        mut self,
        tags: &[S],
        trust: TagTrust,
    ) -> Result<Self, GroupError> {
        self.tags = ItemTags::parse(tags, trust)?;
        Ok(self)
    }

    /// The sensor id.
    #[must_use]
    pub fn id(&self) -> &SensorId {
        &self.id
    }

    /// The sensor class.
    #[must_use]
    pub fn class(&self) -> &SensorClass {
        &self.class
    }

    /// The declared native period, if any.
    #[must_use]
    pub fn native_period(&self) -> Option<Duration> {
        self.native_period
    }

    /// The common-cause tags.
    #[must_use]
    pub fn tags(&self) -> &ItemTags {
        &self.tags
    }
}

/// Common-cause tags for a vote producer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProducerSpec {
    id: ProducerId,
    tags: ItemTags,
}

impl ProducerSpec {
    /// A producer with no tags.
    #[must_use]
    pub fn new(id: ProducerId) -> Self {
        Self {
            id,
            tags: ItemTags::untagged(),
        }
    }

    /// Sets the descriptor tags and how far they are trusted.
    ///
    /// # Errors
    /// Returns [`GroupError`] for a malformed `common-cause:` tag.
    pub fn with_tags<S: AsRef<str>>(
        mut self,
        tags: &[S],
        trust: TagTrust,
    ) -> Result<Self, GroupError> {
        self.tags = ItemTags::parse(tags, trust)?;
        Ok(self)
    }

    /// The producer id.
    #[must_use]
    pub fn id(&self) -> &ProducerId {
        &self.id
    }

    /// The common-cause tags.
    #[must_use]
    pub fn tags(&self) -> &ItemTags {
        &self.tags
    }
}

/// Registered sensors and producers.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SensorRegistry {
    sensors: BTreeMap<SensorId, SensorSpec>,
    producers: BTreeMap<ProducerId, ProducerSpec>,
}

impl SensorRegistry {
    /// An empty registry.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Registers a sensor.
    ///
    /// # Errors
    /// Returns [`RegistryError::DuplicateSensor`] if the id is taken, or
    /// [`RegistryError::ZeroNativePeriod`] for a zero native period.
    pub fn register_sensor(&mut self, spec: SensorSpec) -> Result<(), RegistryError> {
        if spec.native_period.is_some_and(|p| p.is_zero()) {
            return Err(RegistryError::ZeroNativePeriod(spec.id));
        }
        if self.sensors.contains_key(&spec.id) {
            return Err(RegistryError::DuplicateSensor(spec.id));
        }
        self.sensors.insert(spec.id.clone(), spec);
        Ok(())
    }

    /// Registers a producer's tags.
    ///
    /// # Errors
    /// Returns [`RegistryError::DuplicateProducer`] if the id is taken.
    pub fn register_producer(&mut self, spec: ProducerSpec) -> Result<(), RegistryError> {
        if self.producers.contains_key(&spec.id) {
            return Err(RegistryError::DuplicateProducer(spec.id));
        }
        self.producers.insert(spec.id.clone(), spec);
        Ok(())
    }

    /// The spec of `id`, if registered.
    #[must_use]
    pub fn sensor(&self, id: &SensorId) -> Option<&SensorSpec> {
        self.sensors.get(id)
    }

    /// The spec of producer `id`, if registered.
    #[must_use]
    pub fn producer(&self, id: &ProducerId) -> Option<&ProducerSpec> {
        self.producers.get(id)
    }

    /// Every registered sensor id, sorted.
    pub fn sensor_ids(&self) -> impl Iterator<Item = &SensorId> {
        self.sensors.keys()
    }

    /// Every registered sensor with its tags, sorted by id.
    #[must_use]
    pub fn sensor_tags(&self) -> Vec<(SensorId, ItemTags)> {
        self.sensors
            .values()
            .map(|s| (s.id.clone(), s.tags.clone()))
            .collect()
    }

    /// Independence groups over all registered sensors (the rigs).
    #[must_use]
    pub fn sensor_independence(&self) -> IndependenceMap<SensorId> {
        let items: Vec<(SensorId, ItemTags)> = self
            .sensors
            .values()
            .map(|s| (s.id.clone(), s.tags.clone()))
            .collect();
        IndependenceMap::from_items(&items)
    }

    /// Independence groups over all registered producers.
    #[must_use]
    pub fn producer_independence(&self) -> IndependenceMap<ProducerId> {
        let items: Vec<(ProducerId, ItemTags)> = self
            .producers
            .values()
            .map(|p| (p.id.clone(), p.tags.clone()))
            .collect();
        IndependenceMap::from_items(&items)
    }
}
