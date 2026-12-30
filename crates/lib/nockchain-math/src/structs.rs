use nockvm::jets::sort::util::gor;
use nockvm::mem::NockStack;
use nockvm::noun::{Cell, CellHandle, Noun, NounHandle, NounSpace};
use nockvm::unifying_equality::unifying_equality;

use crate::noun_ext::NounMathExt;

#[derive(Copy, Clone)]
pub struct HoonList<'a> {
    pub(super) next: Option<Noun>,
    pub(super) space: &'a NounSpace,
}

impl<'a> Iterator for HoonList<'a> {
    type Item = Noun;

    #[inline(always)]
    fn next(&mut self) -> Option<Self::Item> {
        self.next.take().map(|noun| {
            let cell = noun.in_space(self.space).as_cell().unwrap_or_else(|err| {
                panic!(
                    "Panicked with {err:?} at {}:{} (git sha: {:?})",
                    file!(),
                    line!(),
                    option_env!("GIT_SHA")
                )
            });
            let (head, tail) = cell.head_tail();
            let tail = tail.noun();
            self.next = if tail.is_cell() { Some(tail) } else { None };
            head.noun()
        })
    }
}

impl<'a> HoonList<'a> {
    pub fn try_from(
        n: Noun,
        space: &'a NounSpace,
    ) -> core::result::Result<Self, nockvm::noun::Error> {
        if n.is_cell() {
            let _ = n.in_space(space).as_cell().unwrap_or_else(|err| {
                panic!(
                    "Panicked with {err:?} at {}:{} (git sha: {:?})",
                    file!(),
                    line!(),
                    option_env!("GIT_SHA")
                )
            });
            Ok(HoonList {
                next: Some(n),
                space,
            })
        } else {
            Ok(HoonList { next: None, space })
        }
    }

    pub fn from_cell(c: Cell, space: &'a NounSpace) -> Self {
        Self {
            next: Some(c.as_noun()),
            space,
        }
    }

    pub fn space(&self) -> &'a NounSpace {
        self.space
    }
}

pub fn next_cell(cell: Cell, space: &NounSpace) -> Option<Cell> {
    let cell_handle = CellHandle::new(cell, space);
    let tail = cell_handle.tail().noun();
    if tail.is_cell() {
        let handle = tail.in_space(space).as_cell().unwrap_or_else(|err| {
            panic!(
                "Panicked with {err:?} at {}:{} (git sha: {:?})",
                file!(),
                line!(),
                option_env!("GIT_SHA")
            )
        });
        Some(handle.cell())
    } else {
        None
    }
}

#[allow(dead_code)]
#[derive(Copy, Clone)]
pub struct HoonMap<'a> {
    pub(super) node: Noun,
    pub(super) left: Option<Noun>,
    pub(super) right: Option<Noun>,
    pub(super) space: &'a NounSpace,
}

impl<'a> HoonMap<'a> {
    pub fn get(&self, stack: &mut NockStack, mut k: Noun) -> Option<Noun> {
        let [mut ck, cv] = self.node.uncell(self.space).ok()?;

        if unsafe { unifying_equality(stack, &mut ck, &mut k) } {
            // ?:  =(b p.n.a)
            //   (some q.n.a)
            Some(cv)
        } else if gor(stack, k, ck, self.space).as_direct().map(|v| v.data()) == Ok(0) {
            // ?:  (gor b p.n.a)
            //   $(a l.a)
            let map = Self::try_from(self.left?.in_space(self.space)).ok()?;
            map.get(stack, k)
        } else {
            // $(a r.a)
            let map = Self::try_from(self.right?.in_space(self.space)).ok()?;
            map.get(stack, k)
        }
    }

    #[inline]
    pub fn try_from(n: NounHandle<'a>) -> std::result::Result<Self, nockvm::noun::Error> {
        Self::try_from_cell(n.as_cell()?)
    }

    #[inline]
    pub fn try_from_cell(c: CellHandle<'a>) -> std::result::Result<Self, nockvm::noun::Error> {
        let (node, tail) = c.head_tail();
        let (left, right) = tail.as_cell()?.head_tail();
        Ok(Self {
            node: node.noun(),
            left: left.is_cell().then(|| left.noun()),
            right: right.is_cell().then(|| right.noun()),
            space: c.space(),
        })
    }
}
#[derive(Clone)]
pub struct HoonMapIter<'a> {
    next: Option<Noun>,
    deferred: Vec<Noun>,
    space: &'a NounSpace,
}

impl<'a> Iterator for HoonMapIter<'a> {
    type Item = NounHandle<'a>;

    #[inline(always)]
    fn next(&mut self) -> Option<Self::Item> {
        // Preserve preorder even when a malformed subtree is skipped. Only
        // forks need storage: a single child can be visited directly.
        while let Some(noun) = self.next.take().or_else(|| self.deferred.pop()) {
            let Ok(map) = HoonMap::try_from(noun.in_space(self.space)) else {
                continue;
            };
            if let (Some(_), Some(right)) = (map.left, map.right) {
                self.deferred.push(right);
            }
            self.next = map.left.or(map.right);
            return Some(map.node.in_space(self.space));
        }
        None
    }
}

impl<'a> HoonMapIter<'a> {
    pub fn new(n: &'a NounHandle) -> Self {
        Self {
            next: n.is_cell().then(|| n.noun()),
            deferred: Vec::new(),
            space: n.space(),
        }
    }
}

/// Stream every entry node (`[key value]` slot) of a z-map (treap) in preorder,
/// returning an error on *any* malformed node without allocating an output `Vec`.
///
/// A node must be a `[entry [left right]]` cell; each child must be either a
/// further node cell or the empty-map marker `~` (the atom 0). Single-child
/// spines allocate zero heap memory.
#[inline]
pub fn for_each_zmap_entry_strict<'a, E, M, F>(
    root: &NounHandle<'a>,
    map_err: M,
    mut on_entry: F,
) -> std::result::Result<(), E>
where
    M: Fn(nockvm::noun::Error) -> E,
    F: FnMut(NounHandle<'a>) -> std::result::Result<(), E>,
{
    let mut next = Some(*root);
    let mut deferred: Vec<NounHandle<'a>> = Vec::new();
    while let Some(noun) = next.take().or_else(|| deferred.pop()) {
        if !noun.is_cell() {
            if noun
                .as_atom()
                .map_err(&map_err)?
                .as_u64()
                .map_err(&map_err)?
                != 0
            {
                return Err(map_err(nockvm::noun::Error::NotCell));
            }
            continue;
        }
        let cell = noun.as_cell().map_err(&map_err)?;
        let (entry, children) = cell.head_tail();
        let (left, right) = children.as_cell().map_err(&map_err)?.head_tail();
        on_entry(entry)?;
        if right.is_cell() {
            if left.is_cell() {
                deferred.push(right);
                next = Some(left);
            } else {
                if left
                    .as_atom()
                    .map_err(&map_err)?
                    .as_u64()
                    .map_err(&map_err)?
                    != 0
                {
                    return Err(map_err(nockvm::noun::Error::NotCell));
                }
                next = Some(right);
            }
        } else {
            if right
                .as_atom()
                .map_err(&map_err)?
                .as_u64()
                .map_err(&map_err)?
                != 0
            {
                return Err(map_err(nockvm::noun::Error::NotCell));
            }
            next = Some(left);
        }
    }
    Ok(())
}

/// Strictly collect every entry node (`[key value]` slot) of a z-map (treap),
/// returning an error on *any* malformed node instead of silently skipping it.
///
/// The lenient `HoonMapIter` `Iterator` impl drops malformed subtrees (and
/// callers further `.filter(|e| e.is_cell())` away non-cell entries), which lets
/// a malformed noun decode to a normalized struct in Rust while Hoon
/// `based`/`validate` would reject it — a Rust/Hoon interpretation drift. Use
/// this in consensus transaction decoders so malformed input fails to decode.
///
/// A node must be a `[entry [left right]]` cell; each child must be either a
/// further node cell or the empty-map marker `~` (the atom 0). The returned
/// entry nouns are NOT required to be cells — the caller's decode (e.g.
/// `uncell`) enforces the `[key value]` shape, so a non-cell entry still errors.
pub fn collect_zmap_entries_strict<'a>(
    root: &NounHandle<'a>,
) -> std::result::Result<Vec<NounHandle<'a>>, nockvm::noun::Error> {
    let mut out: Vec<NounHandle<'a>> = Vec::new();
    for_each_zmap_entry_strict(
        root,
        |err| err,
        |entry| {
            out.push(entry);
            Ok::<(), nockvm::noun::Error>(())
        },
    )?;
    Ok(out)
}

/// Stream every element of a proper `0`-terminated Hoon list without allocating
/// an intermediate `Vec`, returning `Error::NotCell` on any improper non-`0` tail.
#[inline]
pub fn for_each_proper_list_item<E, M, F>(
    mut noun: Noun,
    space: &NounSpace,
    map_err: M,
    mut on_item: F,
) -> std::result::Result<(), E>
where
    M: Fn(nockvm::noun::Error) -> E,
    F: FnMut(Noun) -> std::result::Result<(), E>,
{
    while let Ok(cell) = noun.in_space(space).as_cell() {
        let (head, tail) = cell.head_tail();
        on_item(head.noun())?;
        noun = tail.noun();
    }
    if noun
        .in_space(space)
        .as_atom()
        .map_err(&map_err)?
        .as_u64()
        .map_err(&map_err)?
        != 0
    {
        return Err(map_err(nockvm::noun::Error::NotCell));
    }
    Ok(())
}

/// Strictly collect every element of a proper `0`-terminated Hoon list.
///
/// Unlike `HoonList::try_from`, which treats any atom as `~` and stops silently
/// at an improper non-`0` tail, this rejects non-`0` atoms and improper lists
/// with `Error::NotCell` so jet boundaries punt to Hoon instead of truncating.
pub fn collect_proper_list(
    noun: Noun,
    space: &NounSpace,
) -> std::result::Result<Vec<Noun>, nockvm::noun::Error> {
    let mut out = Vec::new();
    for_each_proper_list_item(
        noun,
        space,
        |err| err,
        |item| {
            out.push(item);
            Ok::<(), nockvm::noun::Error>(())
        },
    )?;
    Ok(out)
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicUsize, Ordering};

    use nockvm::noun::{AllocLocation, NounRepr, D, T};
    use nockvm::pma::{Pma, PmaCopy};
    use noun_serde::NounEncode;

    use super::*;
    use crate::zoon::zmap::ZMap;

    fn test_pma_path(label: &str) -> PathBuf {
        static COUNTER: AtomicUsize = AtomicUsize::new(0);

        let id = COUNTER.fetch_add(1, Ordering::Relaxed);
        let pid = std::process::id();
        let mut path = std::env::temp_dir();
        path.push(format!("nockchain_math_{label}_{pid}_{id}.mmap"));
        path
    }

    fn test_pma(label: &str) -> Pma {
        Pma::new(100000, test_pma_path(label)).expect("failed to create test PMA")
    }

    #[test]
    fn preorder_resumes_each_deferred_branch_after_a_skipped_subtree() {
        let mut stack = NockStack::new(nockvm::mem::NOCK_STACK_SIZE_TINY, 0);
        let bad = T(&mut stack, &[D(7), D(1)]);
        let leaf = T(&mut stack, &[D(3), D(0), D(0)]);
        let left = T(&mut stack, &[D(2), bad, leaf]);
        let right = T(&mut stack, &[D(4), leaf, D(0)]);
        let root = T(&mut stack, &[D(1), left, right]);
        let space = stack.noun_space();
        let values: Vec<_> = HoonMapIter::new(&root.in_space(&space))
            .map(|entry| {
                entry
                    .as_atom()
                    .expect("entry")
                    .as_u64()
                    .expect("small atom")
            })
            .collect();
        assert_eq!(values, [1, 2, 3, 4, 3]);
    }

    // Strict z-map collection must reject malformed treap nodes
    // instead of silently skipping them (which would let Rust normalize a noun
    // that Hoon rejects). A treap node is `[entry [left right]]` with each child
    // either a node cell or the empty marker `~` (0).
    #[test]
    fn collect_zmap_entries_strict_accepts_valid_rejects_malformed() {
        let mut stack = NockStack::new(nockvm::mem::NOCK_STACK_SIZE_TINY, 0);

        // valid single-node treap: [[1 2] [~ ~]]
        let entry = T(&mut stack, &[D(1), D(2)]);
        let empty_children = T(&mut stack, &[D(0), D(0)]);
        let good = T(&mut stack, &[entry, empty_children]);

        // malformed: left child is a non-zero atom (neither a node nor ~)
        let bad_children = T(&mut stack, &[D(5), D(0)]);
        let bad_child = T(&mut stack, &[entry, bad_children]);

        // malformed: tail is not a `[left right]` cell
        let bad_tail = T(&mut stack, &[entry, D(7)]);

        let space = stack.noun_space();

        let ok = collect_zmap_entries_strict(&good.in_space(&space))
            .expect("a valid single-node treap should collect");
        assert_eq!(ok.len(), 1, "valid treap should yield exactly one entry");

        assert!(
            collect_zmap_entries_strict(&bad_child.in_space(&space)).is_err(),
            "a non-zero, non-cell subtree must be rejected, not skipped"
        );
        assert!(
            collect_zmap_entries_strict(&bad_tail.in_space(&space)).is_err(),
            "a node whose tail is not a [left right] cell must be rejected"
        );

        // the empty map (~) is valid and yields nothing
        let empty = D(0).in_space(&space);
        assert_eq!(
            collect_zmap_entries_strict(&empty)
                .expect("empty map decodes")
                .len(),
            0
        );
    }

    #[test]
    #[cfg_attr(miri, ignore = "file-backed PMA unsupported in Miri")]
    fn hoon_list_reads_pma_backed_cells() {
        let mut stack = NockStack::new(nockvm::mem::NOCK_STACK_SIZE_TINY, 0);
        let mut pma = test_pma("hoon_list");

        let first = T(&mut stack, &[D(1), D(2)]);
        let second = T(&mut stack, &[D(3), D(4)]);
        let tail = T(&mut stack, &[second, D(0)]);
        let mut list = T(&mut stack, &[first, tail]);

        unsafe {
            list.copy_to_pma(&stack, &mut pma);
        }

        let space = NounSpace::pma_only(&pma);
        let items: Vec<Noun> = HoonList::try_from(list, &space)
            .expect("PMA-backed list should decode")
            .collect();

        assert_eq!(items.len(), 2, "list length should be preserved");
        assert_eq!(
            items[0].in_space(&space).repr(),
            NounRepr::Cell(AllocLocation::PmaOffset),
            "first element should remain a PMA offset-form cell"
        );
        assert_eq!(
            items[1].in_space(&space).repr(),
            NounRepr::Cell(AllocLocation::PmaOffset),
            "second element should remain a PMA offset-form cell"
        );

        let first = items[0]
            .in_space(&space)
            .as_cell()
            .expect("first item should be a cell");
        assert_eq!(
            first
                .head()
                .as_atom()
                .expect("first head should be an atom")
                .as_u64()
                .expect("first head should fit in u64"),
            1
        );
        assert_eq!(
            first
                .tail()
                .as_atom()
                .expect("first tail should be an atom")
                .as_u64()
                .expect("first tail should fit in u64"),
            2
        );

        let second = items[1]
            .in_space(&space)
            .as_cell()
            .expect("second item should be a cell");
        assert_eq!(
            second
                .head()
                .as_atom()
                .expect("second head should be an atom")
                .as_u64()
                .expect("second head should fit in u64"),
            3
        );
        assert_eq!(
            second
                .tail()
                .as_atom()
                .expect("second tail should be an atom")
                .as_u64()
                .expect("second tail should fit in u64"),
            4
        );
    }

    #[test]
    #[cfg_attr(miri, ignore = "file-backed PMA unsupported in Miri")]
    fn hoon_map_get_and_iter_work_for_pma_backed_maps() {
        let mut stack = NockStack::new(nockvm::mem::NOCK_STACK_SIZE_TINY, 0);
        let map = ZMap::try_from_entries(vec![(7u64, 70u64), (3u64, 30u64), (11u64, 110u64)])
            .expect("owned z-map should build");
        let mut map_noun = map.to_noun(&mut stack);
        let mut pma = test_pma("hoon_map");

        unsafe {
            map_noun.copy_to_pma(&stack, &mut pma);
        }

        let space = NounSpace::pma_only(&pma);
        let hoon_map =
            HoonMap::try_from(map_noun.in_space(&space)).expect("PMA-backed map should decode");

        let mut lookup_stack = NockStack::new(nockvm::mem::NOCK_STACK_SIZE_TINY, 0);
        let value = hoon_map
            .get(&mut lookup_stack, D(11))
            .expect("existing key should be found");
        assert_eq!(
            value
                .in_space(&space)
                .as_atom()
                .expect("map lookup value should be an atom")
                .as_u64()
                .expect("map lookup value should fit in u64"),
            110
        );
        assert!(
            hoon_map.get(&mut lookup_stack, D(99)).is_none(),
            "missing key should not resolve"
        );

        let map_handle = map_noun.in_space(&space);
        let mut entries: Vec<(u64, u64)> = HoonMapIter::new(&map_handle)
            .map(|entry| {
                let pair = entry
                    .as_cell()
                    .expect("map iterator should yield entry pairs");
                let key = pair
                    .head()
                    .as_atom()
                    .expect("map iterator key should be an atom")
                    .as_u64()
                    .expect("map iterator key should fit in u64");
                let value = pair
                    .tail()
                    .as_atom()
                    .expect("map iterator value should be an atom")
                    .as_u64()
                    .expect("map iterator value should fit in u64");
                (key, value)
            })
            .collect();
        entries.sort_unstable();

        assert_eq!(entries, vec![(3, 30), (7, 70), (11, 110)]);
    }

    #[test]
    fn collect_proper_list_rejects_non_zero_atoms_and_improper_tails() {
        let mut stack = NockStack::new(nockvm::mem::NOCK_STACK_SIZE_TINY, 0);
        let proper = T(&mut stack, &[D(1), D(2), D(3), D(0)]);
        let improper = T(&mut stack, &[D(1), D(2), D(42)]);
        let indirect_terminator =
            unsafe { nockvm::noun::IndirectAtom::new_raw(&mut stack, 2, [0u64, 1u64].as_ptr()) }
                .as_noun();
        let improper_indirect = T(&mut stack, &[D(1), indirect_terminator]);
        let space = stack.noun_space();

        assert!(collect_proper_list(D(0), &space)
            .expect("empty list")
            .is_empty());
        let elems = collect_proper_list(proper, &space).expect("proper list");
        assert_eq!(elems.len(), 3);
        assert!(collect_proper_list(D(42), &space).is_err());
        assert!(collect_proper_list(improper, &space).is_err());
        assert!(collect_proper_list(indirect_terminator, &space).is_err());
        assert!(collect_proper_list(improper_indirect, &space).is_err());
    }
}
