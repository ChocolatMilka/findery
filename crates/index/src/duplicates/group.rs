//! Pairs gathered into groups: seven copies of one function are one finding,
//! not twenty-one.

use std::collections::HashMap;

use findery_core::api::DuplicateGroup;

use super::corpus::Corpus;
use super::scan::Pair;

/// Groups `pairs`, read the most alike first: a pair whose two rows are free
/// opens a group, and a free row joins the group of the first copy it has.
pub(super) fn group(corpus: &Corpus, pairs: &[Pair]) -> Vec<DuplicateGroup> {
    let mut groups: Vec<DuplicateGroup> = Vec::new();
    let mut group_of: HashMap<usize, usize> = HashMap::new();
    for pair in pairs {
        let (at, joining) = match (group_of.get(&pair.a), group_of.get(&pair.b)) {
            (Some(_), Some(_)) => continue,
            (Some(at), None) => (*at, vec![pair.b]),
            (None, Some(at)) => (*at, vec![pair.a]),
            (None, None) => {
                groups.push(DuplicateGroup {
                    similarity: pair.similarity,
                    overlap: pair.overlap,
                    copies: Vec::new(),
                });
                (groups.len() - 1, vec![pair.a, pair.b])
            }
        };
        for row in joining {
            group_of.insert(row, at);
            groups[at].copies.push(corpus.place(row).clone());
        }
    }
    groups
}
