//! Ordered request packing with independent count and estimated-byte limits.
//! Estimates choose boundaries only; transports must still bound actual data.

pub fn pack<T>(
    items: impl IntoIterator<Item = (T, usize)>,
    max_items: usize,
    max_bytes: usize,
) -> Vec<Vec<T>> {
    assert!(
        max_items > 0 && max_bytes > 0,
        "Batch limits must be positive"
    );
    let mut batches = Vec::new();
    let mut batch = Vec::new();
    let mut bytes = 0usize;
    for (item, size) in items {
        if !batch.is_empty() && (batch.len() == max_items || size > max_bytes.saturating_sub(bytes))
        {
            batches.push(std::mem::take(&mut batch));
            bytes = 0;
        }
        batch.push(item);
        bytes = bytes.saturating_add(size);
    }
    if !batch.is_empty() {
        batches.push(batch);
    }
    batches
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn packing_preserves_order_and_bounds_count_and_bytes_without_dropping_large_items() {
        assert_eq!(
            pack([(1, 3), (2, 4), (3, 2), (4, 7), (5, 1)], 2, 8),
            vec![vec![1, 2], vec![3], vec![4, 5]]
        );
        assert_eq!(
            pack([(1, usize::MAX), (2, usize::MAX), (3, 1)], 10, 8),
            vec![vec![1], vec![2], vec![3]]
        );
        assert!(pack::<u8>([], 1, 1).is_empty());
        assert_eq!(
            pack([(1, 0), (2, 0), (3, 0)], 2, 1),
            vec![vec![1, 2], vec![3]]
        );
    }
}
