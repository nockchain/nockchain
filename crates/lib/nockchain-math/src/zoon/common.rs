use nockvm::jets::JetErr;
use nockvm::mem::NockStack;
use nockvm::noun::{Noun, NounAllocator, NounSpace, D, T};
use noun_serde::{NounDecodeError, NounEncode};

use crate::owned_based_noun::{
    hash_owned_based_noun_varlen, owned_based_noun_decode_error, OwnedBasedNoun,
    OwnedBasedNounError,
};
use crate::tip5;

pub trait TipHasher {
    fn hash_noun_varlen<A: NounAllocator>(
        &self,
        stack: &mut A,
        a: Noun,
    ) -> Result<[u64; 5], JetErr>;
    fn hash_ten_cell(&self, ten: [u64; 10]) -> Result<[u64; 5], JetErr>;
}

pub struct DefaultTipHasher;
impl TipHasher for DefaultTipHasher {
    fn hash_noun_varlen<A: NounAllocator>(
        &self,
        stack: &mut A,
        noun: Noun,
    ) -> Result<[u64; 5], JetErr> {
        let input_space = stack.noun_space();
        crate::tip5::hash::hash_noun_varlen_digest(stack, noun, &input_space)
    }
    fn hash_ten_cell(&self, ten: [u64; 10]) -> Result<[u64; 5], JetErr> {
        if !ten.iter().all(|&x| crate::belt::based_check(x)) {
            return Err(nockvm::jets::util::BAIL_EXIT);
        }
        Ok(crate::tip5::hash::hash_ten_cell(ten))
    }
}

pub fn tip<H: TipHasher, A: NounAllocator>(
    stack: &mut A,
    a: Noun,
    hasher: &H,
) -> Result<[u64; 5], JetErr> {
    hasher.hash_noun_varlen(stack, a)
}

pub fn double_tip<H: TipHasher, A: NounAllocator>(
    stack: &mut A,
    a: Noun,
    hasher: &H,
) -> Result<[u64; 5], JetErr> {
    let hash = hasher.hash_noun_varlen(stack, a)?;
    let mut ten_cell = [0; 10];
    ten_cell[0..5].copy_from_slice(&hash);
    ten_cell[5..].copy_from_slice(&hash);
    hasher.hash_ten_cell(ten_cell)
}

pub fn lth_tip(a: &[u64; 5], b: &[u64; 5]) -> bool {
    for i in (0..=4).rev() {
        if a[i] < b[i] {
            return true;
        } else if a[i] > b[i] {
            return false;
        }
    }
    false
}

pub fn gor_tip<A: NounAllocator, H: TipHasher>(
    stack: &mut A,
    a: &mut Noun,
    b: &mut Noun,
    hasher: &H,
) -> Result<bool, JetErr> {
    let a_tip = tip(stack, *a, hasher)?;
    let b_tip = tip(stack, *b, hasher)?;

    if a_tip == b_tip {
        dor_tip(stack, a, b)
    } else {
        Ok(lth_tip(&a_tip, &b_tip))
    }
}

pub fn mor_tip<A: NounAllocator, H: TipHasher>(
    stack: &mut A,
    a: &mut Noun,
    b: &mut Noun,
    hasher: &H,
) -> Result<bool, JetErr> {
    let a_tip = double_tip(stack, *a, hasher)?;
    let b_tip = double_tip(stack, *b, hasher)?;

    if a_tip == b_tip {
        dor_tip(stack, a, b)
    } else {
        Ok(lth_tip(&a_tip, &b_tip))
    }
}

pub fn dor_tip<A: NounAllocator>(
    stack: &mut A,
    a: &mut Noun,
    b: &mut Noun,
) -> Result<bool, JetErr> {
    use std::collections::HashSet;

    use nockvm::jets::math::util::lth;
    use nockvm::jets::util::BAIL_FAIL;

    const DOR_TIP_MAX_VISITED_PAIRS: usize = 1 << 20;
    if unsafe { a.raw_equals(b) } {
        return Ok(true);
    }
    let space = stack.noun_space();
    let mut visited_cells: HashSet<(u64, u64)> = HashSet::new();
    let mut pairs = vec![(*a, *b)];
    while let Some((mut cur_a, mut cur_b)) = pairs.pop() {
        if unsafe { cur_a.raw_equals(&cur_b) } {
            continue;
        }
        if !cur_a.is_atom() {
            if cur_b.is_atom() {
                return Ok(false);
            }
            let (raw_a, raw_b) = unsafe { (cur_a.as_raw(), cur_b.as_raw()) };
            let key = if raw_a <= raw_b {
                (raw_a, raw_b)
            } else {
                (raw_b, raw_a)
            };
            if visited_cells.contains(&key) {
                continue;
            }
            if visited_cells.len() >= DOR_TIP_MAX_VISITED_PAIRS {
                return Err(BAIL_FAIL);
            }
            visited_cells.insert(key);
            let a_cell = cur_a.in_space(&space).as_cell()?;
            let b_cell = cur_b.in_space(&space).as_cell()?;
            // Push tail before head so preorder traversal compares heads first.
            pairs.push((a_cell.tail().noun(), b_cell.tail().noun()));
            pairs.push((a_cell.head().noun(), b_cell.head().noun()));
        } else if !cur_b.is_atom() {
            return Ok(true);
        } else {
            if unsafe { stack.equals(&mut cur_a, &mut cur_b) } {
                continue;
            }
            let cmp = lth(stack, cur_a.as_atom()?, cur_b.as_atom()?, &space);
            return Ok(unsafe { cmp.raw_equals(&D(0)) });
        }
    }
    Ok(true)
}

pub type OwnedZoonError = OwnedBasedNounError;

pub(crate) fn owned_zoon_decode_error(err: OwnedZoonError) -> NounDecodeError {
    owned_based_noun_decode_error(err)
}

fn hash_ten_limbs(ten: [u64; 10]) -> [u64; 5] {
    tip5::hash::hash_ten_cell(ten)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct OrderedNoun {
    pub(crate) noun: OwnedBasedNoun,
    pub(crate) tip: [u64; 5],
    pub(crate) double_tip: [u64; 5],
}

impl OrderedNoun {
    pub(crate) fn from_noun(noun: Noun, space: &NounSpace) -> Result<Self, OwnedZoonError> {
        let noun = OwnedBasedNoun::from_noun(noun, space)?;
        Ok(Self::from_owned(noun))
    }

    pub(crate) fn encode<T: NounEncode>(value: &T) -> Result<Self, OwnedZoonError> {
        const ORDERED_NOUN_ENCODE_STACK_WORDS: usize = 4 << 20;
        struct ResetGuard<'a>(&'a mut NockStack);
        impl Drop for ResetGuard<'_> {
            fn drop(&mut self) {
                // SAFETY: `OrderedNoun::from_noun` copies every node into an
                // owned `OwnedBasedNoun` and drops its `NounSpace` before this
                // guard executes.
                unsafe { self.0.reset(0) };
            }
        }
        thread_local! {
            static ENCODE_STACK: std::cell::RefCell<Option<NockStack>> =
                const { std::cell::RefCell::new(None) };
        }
        fn encode_on<T: NounEncode>(
            stack: &mut NockStack,
            value: &T,
        ) -> Result<OrderedNoun, OwnedZoonError> {
            let guard = ResetGuard(stack);
            let noun = value.to_noun(guard.0);
            let space = guard.0.noun_space();
            OrderedNoun::from_noun(noun, &space)
        }
        ENCODE_STACK.with(|cell| {
            if let Ok(mut slot) = cell.try_borrow_mut() {
                let stack =
                    slot.get_or_insert_with(|| NockStack::new(ORDERED_NOUN_ENCODE_STACK_WORDS, 0));
                encode_on(stack, value)
            } else {
                let mut stack = NockStack::new(ORDERED_NOUN_ENCODE_STACK_WORDS, 0);
                encode_on(&mut stack, value)
            }
        })
    }

    fn from_owned(noun: OwnedBasedNoun) -> Self {
        let tip = hash_owned_based_noun_varlen(&noun);
        let mut ten = [0u64; 10];
        ten[0..5].copy_from_slice(&tip);
        ten[5..10].copy_from_slice(&tip);
        let double_tip = hash_ten_limbs(ten);
        Self {
            noun,
            tip,
            double_tip,
        }
    }
}

pub(crate) fn dor_owned(left: &OwnedBasedNoun, right: &OwnedBasedNoun) -> bool {
    let mut stack = vec![(left, right)];
    while let Some((left, right)) = stack.pop() {
        match (left, right) {
            (OwnedBasedNoun::Atom(left), OwnedBasedNoun::Atom(right)) => {
                if left != right {
                    return left < right;
                }
            }
            (OwnedBasedNoun::Atom(_), OwnedBasedNoun::Cell(_, _)) => return true,
            (OwnedBasedNoun::Cell(_, _), OwnedBasedNoun::Atom(_)) => return false,
            (
                OwnedBasedNoun::Cell(left_head, left_tail),
                OwnedBasedNoun::Cell(right_head, right_tail),
            ) => {
                stack.push((left_tail.as_ref(), right_tail.as_ref()));
                stack.push((left_head.as_ref(), right_head.as_ref()));
            }
        }
    }
    true
}

pub(crate) fn gor_owned(left: &OrderedNoun, right: &OrderedNoun) -> bool {
    if left.tip == right.tip {
        dor_owned(&left.noun, &right.noun)
    } else {
        lth_tip(&left.tip, &right.tip)
    }
}

pub(crate) fn mor_owned(left: &OrderedNoun, right: &OrderedNoun) -> bool {
    if left.double_tip == right.double_tip {
        dor_owned(&left.noun, &right.noun)
    } else {
        lth_tip(&left.double_tip, &right.double_tip)
    }
}

pub(crate) trait ZTreeValue: Sized {
    type Output;

    fn ordered(&self) -> &OrderedNoun;
    fn same_slot(&self, other: &Self) -> bool;
    fn merge_duplicate(existing: Self, incoming: Self) -> Self;
    fn into_output(self) -> Self::Output;
}

pub(crate) trait ZTreeEncode {
    fn encode_payload<A: NounAllocator>(&self, allocator: &mut A) -> Noun;
}

pub(crate) trait ZTreeDecode: Sized {
    const KIND: &'static str;

    fn decode_payload(noun: &Noun, space: &NounSpace) -> Result<Self, NounDecodeError>;
}

#[derive(Debug)]
pub(crate) struct ZTreeNode<P> {
    payload: P,
    left: Box<ZTree<P>>,
    right: Box<ZTree<P>>,
}

#[derive(Debug, Default)]
pub(crate) enum ZTree<P> {
    #[default]
    Empty,
    Node(Option<Box<ZTreeNode<P>>>),
}

impl<P> Drop for ZTree<P> {
    fn drop(&mut self) {
        let mut stack = Vec::new();
        if let Some(node) = self.take_node() {
            stack.push(node);
        }
        while let Some(mut node) = stack.pop() {
            if let Some(left) = node.left.take_node() {
                stack.push(left);
            }
            if let Some(right) = node.right.take_node() {
                stack.push(right);
            }
        }
    }
}

impl<P: Clone> Clone for ZTree<P> {
    fn clone(&self) -> Self {
        enum Task<'a, P> {
            Visit(&'a ZTree<P>),
            Build(P),
        }
        let mut work = vec![Task::Visit(self)];
        let mut out = Vec::new();
        while let Some(task) = work.pop() {
            match task {
                Task::Visit(tree) => match tree.as_node() {
                    None => out.push(Self::Empty),
                    Some(node) => {
                        work.push(Task::Build(node.payload.clone()));
                        work.push(Task::Visit(&node.right));
                        work.push(Task::Visit(&node.left));
                    }
                },
                Task::Build(payload) => {
                    let right = out.pop().unwrap_or(Self::Empty);
                    let left = out.pop().unwrap_or(Self::Empty);
                    out.push(Self::from_parts(payload, left, right));
                }
            }
        }
        out.pop().unwrap_or(Self::Empty)
    }
}

impl<P: PartialEq> PartialEq for ZTree<P> {
    fn eq(&self, other: &Self) -> bool {
        let mut stack = vec![(self, other)];
        while let Some((left, right)) = stack.pop() {
            match (left.as_node(), right.as_node()) {
                (None, None) => {}
                (Some(left_node), Some(right_node)) => {
                    if left_node.payload != right_node.payload {
                        return false;
                    }
                    stack.push((&left_node.right, &right_node.right));
                    stack.push((&left_node.left, &right_node.left));
                }
                _ => return false,
            }
        }
        true
    }
}

impl<P: Eq> Eq for ZTree<P> {}

impl<P> ZTree<P> {
    fn from_parts(payload: P, left: Self, right: Self) -> Self {
        Self::Node(Some(Box::new(ZTreeNode {
            payload,
            left: Box::new(left),
            right: Box::new(right),
        })))
    }

    fn as_node(&self) -> Option<&ZTreeNode<P>> {
        match self {
            Self::Empty => None,
            Self::Node(node) => node.as_deref(),
        }
    }

    fn take_node(&mut self) -> Option<Box<ZTreeNode<P>>> {
        match self {
            Self::Empty => None,
            Self::Node(slot) => slot.take(),
        }
    }

    pub(crate) fn len(&self) -> usize {
        let mut count = 0usize;
        let mut stack = vec![self];
        while let Some(tree) = stack.pop() {
            if let Some(node) = tree.as_node() {
                count = count.saturating_add(1);
                stack.push(&node.right);
                stack.push(&node.left);
            }
        }
        count
    }

    pub(crate) fn iter(&self) -> ZTreeIter<'_, P> {
        ZTreeIter { stack: vec![self] }
    }

    pub(crate) fn fold<R, F>(&self, empty: &R, node: &F) -> R
    where
        R: Clone,
        F: Fn(&P, R, R) -> R,
    {
        enum Task<'a, P> {
            Visit(&'a ZTree<P>),
            Combine(&'a P),
        }
        let mut work = vec![Task::Visit(self)];
        let mut results = Vec::new();
        while let Some(task) = work.pop() {
            match task {
                Task::Visit(tree) => match tree.as_node() {
                    None => results.push(empty.clone()),
                    Some(current) => {
                        work.push(Task::Combine(&current.payload));
                        work.push(Task::Visit(&current.right));
                        work.push(Task::Visit(&current.left));
                    }
                },
                Task::Combine(payload) => {
                    let right = results.pop().unwrap_or_else(|| empty.clone());
                    let left = results.pop().unwrap_or_else(|| empty.clone());
                    results.push(node(payload, left, right));
                }
            }
        }
        results.pop().unwrap_or_else(|| empty.clone())
    }

    pub(crate) fn try_fold<R, E, FEmpty, FNode>(
        &self,
        empty: &mut FEmpty,
        node: &mut FNode,
    ) -> Result<R, E>
    where
        FEmpty: FnMut() -> Result<R, E>,
        FNode: FnMut(&P, R, R) -> Result<R, E>,
    {
        enum Task<'a, P> {
            Visit(&'a ZTree<P>),
            Combine(&'a P),
        }
        let mut work = vec![Task::Visit(self)];
        let mut results = Vec::new();
        while let Some(task) = work.pop() {
            match task {
                Task::Visit(tree) => match tree.as_node() {
                    None => results.push(empty()?),
                    Some(current) => {
                        work.push(Task::Combine(&current.payload));
                        work.push(Task::Visit(&current.right));
                        work.push(Task::Visit(&current.left));
                    }
                },
                Task::Combine(payload) => {
                    let Some(right) = results.pop() else {
                        return empty();
                    };
                    let Some(left) = results.pop() else {
                        return empty();
                    };
                    results.push(node(payload, left, right)?);
                }
            }
        }
        match results.pop() {
            Some(result) => Ok(result),
            None => empty(),
        }
    }
}

pub(crate) struct ZTreeIter<'a, P> {
    stack: Vec<&'a ZTree<P>>,
}

impl<'a, P> Iterator for ZTreeIter<'a, P> {
    type Item = &'a P;

    fn next(&mut self) -> Option<Self::Item> {
        while let Some(tree) = self.stack.pop() {
            let Some(node) = tree.as_node() else {
                continue;
            };
            self.stack.push(&node.right);
            self.stack.push(&node.left);
            return Some(&node.payload);
        }
        None
    }
}

impl<P: ZTreeValue> ZTree<P> {
    pub(crate) fn insert(self, candidate: P) -> (Self, bool) {
        enum Side<P> {
            Left(P, Box<ZTree<P>>),
            Right(P, Box<ZTree<P>>),
        }
        let mut path = Vec::new();
        let mut cursor = self;
        let (mut subtree, added) = loop {
            match cursor.take_node() {
                None => {
                    break (
                        Box::new(ZTreeNode {
                            payload: candidate,
                            left: Box::new(Self::Empty),
                            right: Box::new(Self::Empty),
                        }),
                        true,
                    );
                }
                Some(mut node) => {
                    if candidate.same_slot(&node.payload) {
                        node.payload = P::merge_duplicate(node.payload, candidate);
                        break (node, false);
                    }
                    if gor_owned(candidate.ordered(), node.payload.ordered()) {
                        let next = *node.left;
                        path.push(Side::Left(node.payload, node.right));
                        cursor = next;
                    } else {
                        let next = *node.right;
                        path.push(Side::Right(node.payload, node.left));
                        cursor = next;
                    }
                }
            }
        };

        while let Some(step) = path.pop() {
            match step {
                Side::Left(payload, right) => {
                    if !added || mor_owned(payload.ordered(), subtree.payload.ordered()) {
                        subtree = Box::new(ZTreeNode {
                            payload,
                            left: Box::new(Self::Node(Some(subtree))),
                            right,
                        });
                    } else {
                        let inserted_right =
                            std::mem::replace(&mut subtree.right, Box::new(Self::Empty));
                        let new_right = Self::Node(Some(Box::new(ZTreeNode {
                            payload,
                            left: inserted_right,
                            right,
                        })));
                        subtree.right = Box::new(new_right);
                    }
                }
                Side::Right(payload, left) => {
                    if !added || mor_owned(payload.ordered(), subtree.payload.ordered()) {
                        subtree = Box::new(ZTreeNode {
                            payload,
                            left,
                            right: Box::new(Self::Node(Some(subtree))),
                        });
                    } else {
                        let inserted_left =
                            std::mem::replace(&mut subtree.left, Box::new(Self::Empty));
                        let new_left = Self::Node(Some(Box::new(ZTreeNode {
                            payload,
                            left,
                            right: inserted_left,
                        })));
                        subtree.left = Box::new(new_left);
                    }
                }
            }
        }

        (Self::Node(Some(subtree)), added)
    }

    pub(crate) fn into_outputs(mut self, out: &mut Vec<P::Output>) {
        let mut stack = Vec::new();
        if let Some(node) = self.take_node() {
            stack.push(node);
        }
        while let Some(mut node) = stack.pop() {
            let right = node.right.take_node();
            let left = node.left.take_node();
            out.push(node.payload.into_output());
            if let Some(right) = right {
                stack.push(right);
            }
            if let Some(left) = left {
                stack.push(left);
            }
        }
    }
}

impl<P: ZTreeEncode> ZTree<P> {
    pub(crate) fn to_noun<A: NounAllocator>(&self, allocator: &mut A) -> Noun {
        enum Task<'a, P> {
            Visit(&'a ZTree<P>),
            Build(Noun),
        }
        let mut work = vec![Task::Visit(self)];
        let mut out = Vec::new();
        while let Some(task) = work.pop() {
            match task {
                Task::Visit(tree) => match tree.as_node() {
                    None => out.push(D(0)),
                    Some(node) => {
                        let payload = node.payload.encode_payload(allocator);
                        work.push(Task::Build(payload));
                        work.push(Task::Visit(&node.right));
                        work.push(Task::Visit(&node.left));
                    }
                },
                Task::Build(payload) => {
                    let right = out.pop().unwrap_or(D(0));
                    let left = out.pop().unwrap_or(D(0));
                    out.push(T(allocator, &[payload, left, right]));
                }
            }
        }
        out.pop().unwrap_or(D(0))
    }
}

impl<P: ZTreeDecode> ZTree<P> {
    pub(crate) fn from_noun(noun: &Noun, space: &NounSpace) -> Result<Self, NounDecodeError> {
        enum Task<P> {
            Visit(Noun),
            Build(P),
        }
        let mut work = vec![Task::Visit(*noun)];
        let mut out = Vec::new();
        while let Some(task) = work.pop() {
            match task {
                Task::Visit(current) => {
                    if let Ok(atom) = current.in_space(space).as_atom() {
                        if atom.as_u64()? == 0 {
                            out.push(Self::Empty);
                            continue;
                        }
                        return Err(NounDecodeError::Custom(format!(
                            "{} encountered unexpected non-zero atom",
                            P::KIND
                        )));
                    }

                    let cell = current.in_space(space).as_cell()?;
                    let payload = P::decode_payload(&cell.head().noun(), space)?;
                    let branches = cell.tail().as_cell().map_err(|_| {
                        NounDecodeError::Custom(format!("{} branches must be a cell", P::KIND))
                    })?;
                    work.push(Task::Build(payload));
                    work.push(Task::Visit(branches.tail().noun()));
                    work.push(Task::Visit(branches.head().noun()));
                }
                Task::Build(payload) => {
                    let right = out.pop().ok_or_else(|| {
                        NounDecodeError::Custom(format!("{} missing right branch", P::KIND))
                    })?;
                    let left = out.pop().ok_or_else(|| {
                        NounDecodeError::Custom(format!("{} missing left branch", P::KIND))
                    })?;
                    out.push(Self::from_parts(payload, left, right));
                }
            }
        }
        out.pop().ok_or(NounDecodeError::ExpectedCell)
    }
}

#[cfg(test)]
pub(crate) mod test_support {
    use noun_serde::{NounDecode, NounDecodeError, NounEncode};
    use quickcheck::{empty_shrinker, Arbitrary, Gen};

    use super::*;

    #[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
    pub(crate) enum BoundedTreeValue {
        Atom(u16),
        Cell(Box<BoundedTreeValue>, Box<BoundedTreeValue>),
    }

    impl BoundedTreeValue {
        fn arbitrary_at_depth(g: &mut Gen, depth: usize) -> Self {
            let max_depth = 3;
            if depth >= max_depth || bool::arbitrary(g) {
                Self::Atom(u16::arbitrary(g))
            } else {
                Self::Cell(
                    Box::new(Self::arbitrary_at_depth(g, depth + 1)),
                    Box::new(Self::arbitrary_at_depth(g, depth + 1)),
                )
            }
        }
    }

    impl Arbitrary for BoundedTreeValue {
        fn arbitrary(g: &mut Gen) -> Self {
            Self::arbitrary_at_depth(g, 0)
        }

        fn shrink(&self) -> Box<dyn Iterator<Item = Self>> {
            empty_shrinker()
        }
    }

    impl NounEncode for BoundedTreeValue {
        fn to_noun<A: NounAllocator>(&self, allocator: &mut A) -> Noun {
            match self {
                Self::Atom(atom) => u64::from(*atom).to_noun(allocator),
                Self::Cell(left, right) => {
                    let left = left.to_noun(allocator);
                    let right = right.to_noun(allocator);
                    T(allocator, &[left, right])
                }
            }
        }
    }

    impl NounDecode for BoundedTreeValue {
        fn from_noun(noun: &Noun, space: &NounSpace) -> Result<Self, NounDecodeError> {
            if let Ok(atom) = noun.in_space(space).as_atom() {
                let atom = atom.as_u64().map_err(|_| {
                    NounDecodeError::Custom("atom too large for bounded value".into())
                })?;
                let atom = u16::try_from(atom).map_err(|_| {
                    NounDecodeError::Custom("atom too large for bounded value".into())
                })?;
                Ok(Self::Atom(atom))
            } else {
                let cell = noun.in_space(space).as_cell()?;
                Ok(Self::Cell(
                    Box::new(Self::from_noun(&cell.head().noun(), space)?),
                    Box::new(Self::from_noun(&cell.tail().noun(), space)?),
                ))
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use nockvm::mem::NockStack;
    use nockvm::noun::{D, T};

    use super::dor_tip;

    #[test]
    fn dor_tip_matches_hoon_for_mixed_atom_cell_inputs() {
        let mut stack = NockStack::new(nockvm::mem::NOCK_STACK_SIZE_TINY, 0);
        let cell = T(&mut stack, &[D(1), D(2)]);

        let mut atom_vs_cell_left = D(7);
        let mut atom_vs_cell_right = cell;
        assert!(
            dor_tip(&mut stack, &mut atom_vs_cell_left, &mut atom_vs_cell_right)
                .expect("dor-tip should succeed")
        );

        let mut cell_vs_atom_left = cell;
        let mut cell_vs_atom_right = D(7);
        assert!(
            !dor_tip(&mut stack, &mut cell_vs_atom_left, &mut cell_vs_atom_right)
                .expect("dor-tip should succeed")
        );

        // Regresses Roswell parity failure where matching deep heads should recurse to tails.
        let pair = T(&mut stack, &[D(1), D(2)]);
        let head = T(&mut stack, &[pair, D(3)]);
        let mut deep_left = T(&mut stack, &[head, D(4)]);
        let mut deep_right = T(&mut stack, &[head, D(5)]);
        assert!(
            dor_tip(&mut stack, &mut deep_left, &mut deep_right).expect("dor-tip should succeed"),
            "expected dor-tip to compare tails when deep heads are equal"
        );
    }

    #[test]
    fn ztree_deep_chain_is_iterative_and_ordered_encode_reuses_stack() {
        #[derive(Debug, Clone, PartialEq, Eq)]
        struct AtomPayload(u64);

        impl super::ZTreeEncode for AtomPayload {
            fn encode_payload<A: nockvm::noun::NounAllocator>(
                &self,
                _allocator: &mut A,
            ) -> nockvm::noun::Noun {
                D(self.0)
            }
        }

        impl super::ZTreeDecode for AtomPayload {
            const KIND: &'static str = "test-ztree";

            fn decode_payload(
                noun: &nockvm::noun::Noun,
                space: &nockvm::noun::NounSpace,
            ) -> Result<Self, noun_serde::NounDecodeError> {
                Ok(Self(noun.in_space(space).as_atom()?.as_u64()?))
            }
        }

        let depth = 50_000usize;
        std::thread::Builder::new()
            .stack_size(2 * 1024 * 1024)
            .spawn(move || {
                let mut stack = NockStack::new(2 << 20, 0);
                let mut noun = D(0);
                for i in 0..depth {
                    let branches = T(&mut stack, &[noun, D(0)]);
                    noun = T(&mut stack, &[D(i as u64), branches]);
                }
                let space = stack.noun_space();
                let tree = super::ZTree::<AtomPayload>::from_noun(&noun, &space)
                    .expect("deep left-nested z-tree should decode iteratively");
                assert_eq!(tree.len(), depth);
                let cloned = tree.clone();
                assert_eq!(tree, cloned);
                let mut encoded = tree.to_noun(&mut stack);
                assert!(unsafe {
                    nockvm::noun::NounAllocator::equals(&mut stack, &mut noun, &mut encoded)
                });
                drop(cloned);
                drop(tree);
            })
            .expect("spawn worker thread")
            .join()
            .expect("deep ZTree ops must not overflow the 2 MiB thread stack");

        for i in 0..200u64 {
            let ordered = super::OrderedNoun::encode(&i).expect("based atom should encode");
            assert_eq!(
                ordered.noun,
                crate::owned_based_noun::OwnedBasedNoun::try_atom(i).expect("atom is based")
            );
        }
    }
}
