//! Keep validated chunks once; differing observation slots do not trigger reads.
use serde_json::{Value, json};

pub(super) struct SnapshotParts {
    minimum_slot: u64,
    parts: Vec<Option<(u64, Vec<Value>)>>,
}

impl SnapshotParts {
    pub(super) fn new(count: usize, minimum_slot: u64) -> Self {
        Self {
            minimum_slot,
            parts: vec![None; count],
        }
    }
    pub(super) fn minimum_slot(&self) -> u64 {
        self.minimum_slot
    }
    pub(super) fn pending(&self) -> Vec<usize> {
        self.parts
            .iter()
            .enumerate()
            .filter_map(|(i, part)| part.is_none().then_some(i))
            .collect()
    }
    pub(super) fn include(&mut self, index: usize, slot: u64, values: &[Value]) {
        self.parts[index].get_or_insert_with(|| (slot, values.to_vec()));
    }
    pub(super) fn finish(&mut self) -> Option<Value> {
        if self.parts.iter().any(Option::is_none) {
            return None;
        }
        let first = self
            .parts
            .iter()
            .map(|part| part.as_ref().expect("Complete chunk").0)
            .min()?;
        let last = self
            .parts
            .iter()
            .map(|part| part.as_ref().expect("Complete chunk").0)
            .max()?;
        let values = self
            .parts
            .iter_mut()
            .flat_map(|part| part.take().expect("Complete chunk").1)
            .collect::<Vec<_>>();
        Some(
            json!({"context":{"slot":(first == last).then_some(first),"slotRange":{"min":first,"max":last}},"value":values}),
        )
    }
}
