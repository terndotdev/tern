//! `diffLines` with the options `structuredPatch` passes: jsdiff's Myers diff (`diff/base.js`)
//! over line tokens (`diff/line.js`), compared by plain string equality.

use std::rc::Rc;

/// A run of lines the diff keeps, adds or removes, as jsdiff's change objects.
pub(super) struct Change<'a> {
    pub added: bool,
    pub removed: bool,
    /// The run's line tokens, each with its line break when it has one.
    pub lines: Vec<&'a str>,
}

/// A component of a path through the edit graph, linked back to the one before it.
struct Component {
    count: usize,
    added: bool,
    removed: bool,
    previous: Option<Rc<Component>>,
}

impl Drop for Component {
    /// Unlinks the chain one component at a time, so a long diff does not drop recursively.
    fn drop(&mut self) {
        let mut next = self.previous.take();
        while let Some(component) = next {
            match Rc::try_unwrap(component) {
                Ok(mut component) => next = component.previous.take(),
                Err(_) => break,
            }
        }
    }
}

/// How far a path has reached in the old tokens, and its last component.
#[derive(Clone)]
struct Path {
    old_pos: isize,
    last: Option<Rc<Component>>,
}

/// `tokenize` of `diff/line.js`: splitting on `/(\n|\r\n)/` and gluing each break back onto its
/// line gives every line up to and including its `\n`, then the rest when it is not empty, which
/// is what `split_inclusive` gives. `removeEmpty` has nothing to drop from that.
fn tokenize(value: &str) -> Vec<&str> {
    value.split_inclusive('\n').collect()
}

/// `diffLines(old, new, { maxEditLength })`, or `None` when the edit length passes
/// `max_edit_length`, as jsdiff returns `undefined`.
pub(super) fn diff_lines<'a>(
    old: &'a str,
    new: &'a str,
    max_edit_length: Option<usize>,
) -> Option<Vec<Change<'a>>> {
    let old_tokens = tokenize(old);
    let new_tokens = tokenize(new);
    let old_len = old_tokens.len() as isize;
    let new_len = new_tokens.len() as isize;

    let mut max = old_tokens.len() + new_tokens.len();
    if let Some(limit) = max_edit_length {
        max = max.min(limit);
    }
    let max = max as isize;

    // jsdiff keys `bestPath` by diagonal, which runs from -(editLength + 1) to editLength + 1.
    let offset = max + 1;
    let slot = |diagonal: isize| (diagonal + offset) as usize;
    let mut best_path: Vec<Option<Path>> = (0..2 * max + 3).map(|_| None).collect();

    let mut seed = Path {
        old_pos: -1,
        last: None,
    };
    let new_pos = extract_common(&mut seed, &new_tokens, &old_tokens, 0);
    if seed.old_pos + 1 >= old_len && new_pos + 1 >= new_len {
        return Some(build_values(seed.last, &new_tokens, &old_tokens));
    }
    best_path[slot(0)] = Some(seed);

    let mut min_diagonal = isize::MIN;
    let mut max_diagonal = isize::MAX;
    let mut edit_length: isize = 1;
    while edit_length <= max {
        let mut diagonal = min_diagonal.max(-edit_length);
        while diagonal <= max_diagonal.min(edit_length) {
            let remove_path = best_path[slot(diagonal - 1)].take();
            let add_path = best_path[slot(diagonal + 1)].as_ref();

            let can_add = add_path.is_some_and(|path| {
                let add_new_pos = path.old_pos - diagonal;
                0 <= add_new_pos && add_new_pos < new_len
            });
            let can_remove = remove_path
                .as_ref()
                .is_some_and(|path| path.old_pos + 1 < old_len);
            if !can_add && !can_remove {
                best_path[slot(diagonal)] = None;
                diagonal += 2;
                continue;
            }

            // Branch from the path that has gone farthest in the old tokens without leaving the
            // edit graph; a tie removes.
            let mut base = match (&remove_path, add_path) {
                (Some(remove), Some(add))
                    if !can_remove || (can_add && remove.old_pos < add.old_pos) =>
                {
                    add_to_path(add, true, false, 0)
                }
                (Some(remove), _) => add_to_path(remove, false, true, 1),
                (None, Some(add)) => add_to_path(add, true, false, 0),
                (None, None) => unreachable!("a path can add or remove"),
            };
            let new_pos = extract_common(&mut base, &new_tokens, &old_tokens, diagonal);
            if base.old_pos + 1 >= old_len && new_pos + 1 >= new_len {
                return Some(build_values(base.last, &new_tokens, &old_tokens));
            }
            if base.old_pos + 1 >= old_len {
                max_diagonal = max_diagonal.min(diagonal - 1);
            }
            if new_pos + 1 >= new_len {
                min_diagonal = min_diagonal.max(diagonal + 1);
            }
            best_path[slot(diagonal)] = Some(base);
            diagonal += 2;
        }
        edit_length += 1;
    }
    None
}

/// `addToPath`: one more added or removed token, merged into the last component when it is the
/// same kind.
fn add_to_path(path: &Path, added: bool, removed: bool, old_pos_inc: isize) -> Path {
    let last = match &path.last {
        Some(last) if last.added == added && last.removed == removed => Component {
            count: last.count + 1,
            added,
            removed,
            previous: last.previous.clone(),
        },
        _ => Component {
            count: 1,
            added,
            removed,
            previous: path.last.clone(),
        },
    };
    Path {
        old_pos: path.old_pos + old_pos_inc,
        last: Some(Rc::new(last)),
    }
}

/// `extractCommon`: follows the diagonal while the tokens match, and returns the new position.
fn extract_common(path: &mut Path, new: &[&str], old: &[&str], diagonal: isize) -> isize {
    let new_len = new.len() as isize;
    let old_len = old.len() as isize;
    let mut old_pos = path.old_pos;
    let mut new_pos = old_pos - diagonal;
    let mut common_count = 0;
    while new_pos + 1 < new_len
        && old_pos + 1 < old_len
        && old[(old_pos + 1) as usize] == new[(new_pos + 1) as usize]
    {
        new_pos += 1;
        old_pos += 1;
        common_count += 1;
    }
    if common_count > 0 {
        path.last = Some(Rc::new(Component {
            count: common_count,
            added: false,
            removed: false,
            previous: path.last.take(),
        }));
    }
    path.old_pos = old_pos;
    new_pos
}

/// `buildValues`: the components in order with their tokens; kept lines come from the new text.
fn build_values<'a>(
    last: Option<Rc<Component>>,
    new: &[&'a str],
    old: &[&'a str],
) -> Vec<Change<'a>> {
    let mut components = Vec::new();
    let mut next = last;
    while let Some(component) = next {
        components.push((component.count, component.added, component.removed));
        next = component.previous.clone();
    }
    components.reverse();

    let mut new_pos = 0;
    let mut old_pos = 0;
    components
        .into_iter()
        .map(|(count, added, removed)| {
            let lines = if !removed {
                let lines = new[new_pos..new_pos + count].to_vec();
                new_pos += count;
                if !added {
                    old_pos += count;
                }
                lines
            } else {
                let lines = old[old_pos..old_pos + count].to_vec();
                old_pos += count;
                lines
            };
            Change {
                added,
                removed,
                lines,
            }
        })
        .collect()
}
