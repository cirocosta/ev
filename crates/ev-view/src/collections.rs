//! Small list and set helpers no one view owns.

/// How many items `old` and `new` share at their start, and then at their
/// end, without counting any item twice.
pub(crate) fn common_ends<T: PartialEq>(old: &[T], new: &[T]) -> (usize, usize) {
    let prefix = old.iter().zip(new).take_while(|(a, b)| a == b).count();
    let room = old.len().min(new.len()) - prefix;
    let suffix = old
        .iter()
        .rev()
        .zip(new.iter().rev())
        .take(room)
        .take_while(|(a, b)| a == b)
        .count();
    (prefix, suffix)
}

/// Adds `key` to `set`, or removes it when it is there.
pub(crate) fn flip<T: std::hash::Hash + Eq, S: std::hash::BuildHasher>(
    set: &mut std::collections::HashSet<T, S>,
    key: T,
) {
    if !set.remove(&key) {
        set.insert(key);
    }
}
