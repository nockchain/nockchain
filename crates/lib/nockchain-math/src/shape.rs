use nockvm::jets::util::BAIL_FAIL;
use nockvm::jets::JetErr;
use nockvm::noun::{Noun, NounAllocator, NounSpace, D, T};
use noun_serde::NounEncode;

/// Maximum logical traversal steps permitted for `dyck` and `leaf_sequence`,
/// matching `DYCK_WALK_MAX_NODES` in `tip5::hash` and `MAX_LEAF_COUNT` in
/// `shape_jets::num_of_leaves_jet`.
const SHAPE_WALK_MAX_NODES: usize = 1 << 20;

pub fn dyck<A: NounAllocator>(stack: &mut A, t: Noun, space: &NounSpace) -> Result<Noun, JetErr> {
    enum Task {
        Walk(Noun),
        CloseHead,
    }

    let mut work = vec![Task::Walk(t)];
    let mut bits = Vec::<u64>::new();
    let mut steps = 0usize;

    while let Some(task) = work.pop() {
        steps += 1;
        if steps > SHAPE_WALK_MAX_NODES {
            return Err(BAIL_FAIL);
        }
        match task {
            Task::Walk(current) => {
                if !current.is_atom() {
                    let cell = current.in_space(space).as_cell()?;
                    bits.push(0);
                    work.push(Task::Walk(cell.tail().noun()));
                    work.push(Task::CloseHead);
                    work.push(Task::Walk(cell.head().noun()));
                }
            }
            Task::CloseHead => bits.push(1),
        }
    }

    let mut acc = D(0);
    for bit in bits.into_iter().rev() {
        acc = T(stack, &[D(bit), acc]);
    }
    Ok(acc)
}

pub fn leaf_sequence<A: NounAllocator>(
    stack: &mut A,
    t: Noun,
    space: &NounSpace,
) -> Result<Noun, JetErr> {
    let mut leaf: Vec<u64> = Vec::<u64>::new();
    do_leaf_sequence(t, &mut leaf, space)?;
    let res = leaf.to_noun(stack);
    Ok(res)
}

pub fn do_leaf_sequence(noun: Noun, vec: &mut Vec<u64>, space: &NounSpace) -> Result<(), JetErr> {
    let mut work = vec![noun];
    let mut steps = 0usize;

    while let Some(current) = work.pop() {
        steps += 1;
        if steps > SHAPE_WALK_MAX_NODES {
            return Err(BAIL_FAIL);
        }
        if current.is_atom() {
            vec.push(current.in_space(space).as_atom()?.as_u64()?);
        } else {
            let cell = current.in_space(space).as_cell()?;
            work.push(cell.tail().noun());
            work.push(cell.head().noun());
        }
    }
    Ok(())
}
