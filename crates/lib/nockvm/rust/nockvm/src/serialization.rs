use std::sync::Arc;

use bitvec::prelude::{BitSlice, Lsb0};
use either::Either::{Left, Right};

use crate::hamt::MutHamt;
use crate::interpreter::Error::{self, *};
use crate::interpreter::Mote::*;
use crate::mem::NockStack;
use crate::noun::{Atom, Cell, CellHandle, DirectAtom, IndirectAtom, Noun, NounSpace, D};

crate::gdb!();

/// Calculate the number of bits needed to represent an atom
pub fn met0_usize(atom: Atom, space: &NounSpace) -> usize {
    let atom_handle = atom.in_space(space);
    let atom_bitslice = atom_handle.as_bitslice();
    atom_bitslice.last_one().map_or(0, |last_one| last_one + 1)
}

/// Calculate the number of bits needed to represent a u64 as a usize
pub fn met0_u64_to_usize(x: u64) -> usize {
    let usize_bitslice = BitSlice::<u64, Lsb0>::from_element(&x);
    usize_bitslice.last_one().map_or(0, |last_one| last_one + 1)
}

/// Read the next bit from the bitslice and advance the cursor
pub fn next_bit(cursor: &mut usize, slice: &BitSlice<u64, Lsb0>) -> bool {
    if (*slice).len() > *cursor {
        let res = slice[*cursor];
        *cursor += 1;
        res
    } else {
        false
    }
}

/// Reads the next up to n bits from the bitslice and advance the cursor
pub fn next_up_to_n_bits<'a>(
    cursor: &mut usize,
    slice: &'a BitSlice<u64, Lsb0>,
    n: usize,
) -> &'a BitSlice<u64, Lsb0> {
    let res = if (slice).len() >= *cursor + n {
        &slice[*cursor..*cursor + n]
    } else if slice.len() > *cursor {
        &slice[*cursor..]
    } else {
        BitSlice::<u64, Lsb0>::empty()
    };
    *cursor += n;
    res
}

/// Get the remaining bits from the cursor position
pub fn rest_bits(cursor: usize, slice: &BitSlice<u64, Lsb0>) -> &BitSlice<u64, Lsb0> {
    if slice.len() > cursor {
        &slice[cursor..]
    } else {
        BitSlice::<u64, Lsb0>::empty()
    }
}

#[derive(Copy, Clone)]
enum CueStackEntry {
    DestinationPointer(*mut Noun),
    BackRef(u64, *const Noun),
}

/// Deserialize a noun from a BitSlice
///
/// This function implements the inverse of jam, unpacking a serialized noun.
///
/// Corresponds to `++cue` in the hoon stdlib, but uses a stack-based approach instead of recursion:
///
/// ```hoon
/// ++  cue                                                 ::  unpack
///   ~/  %cue
///   |=  a=@
///   ^-  *
///   =+  b=0
///   =+  m=`(map @ *)`~
///   =<  q
///   |-  ^-  [p=@ q=* r=(map @ *)]
///   ?:  =(0 (cut 0 [b 1] a))
///     =+  c=(rub +(b) a)
///     [+(p.c) q.c (~(put by m) b q.c)]
///   =+  c=(add 2 b)
///   ?:  =(0 (cut 0 [+(b) 1] a))
///     =+  u=$(b c)
///     =+  v=$(b (add p.u c), m r.u)
///     =+  w=[q.u q.v]
///     [(add 2 (add p.u p.v)) w (~(put by r.v) b w)]
///   =+  d=(rub c a)
///   [(add 2 p.d) (need (~(get by m) q.d)) m]
/// ```
///
/// The deserialization process works as follows:
/// - 0 bit: Indicates an atom follows
/// - 10 bits: Indicates a cell follows
/// - 11 bits: Indicates a backreference follows
///
/// # Arguments
/// * `stack` - A mutable reference to the NockStack
/// * `buffer` - A reference to a BitSlice containing the serialized noun
/// * `use_offset_tags` - If true, create nouns in offset form during deserialization.
///   When false, nouns are created in stack-pointer form. The returned noun is preserved into
///   the previous frame and returned in stack-pointer form either way.
///
/// # Returns
/// A Result containing either the deserialized Noun or an Error
///
/// # Output form
///
/// The return value is preserved into the previous frame using stack-pointer tags, so the
/// returned noun is in stack-pointer form. `use_offset_tags` only affects the temporary
/// representation during deserialization inside the current frame.
///
/// If you need stack-pointer-form nouns without preserving into the previous frame, use
/// `cue_into_stack_pointer_form()`, which manually manages the frame.
///
/// **Additional caveat with backrefs:** When the serialized data contains backreferences
/// (structural sharing), the result may have *mixed* tagging (some stack-pointer, some offset)
/// due to interactions between `unifying_equality` in the HAMT and the preserve step.
fn cue_bitslice_with_mode(
    stack: &mut NockStack,
    buffer: &BitSlice<u64, Lsb0>,
    use_offset_tags: bool,
) -> Result<Noun, Error> {
    let backref_map = MutHamt::<Noun>::new(stack);
    let mut result = D(0);
    let mut cursor = 0;
    let space = if use_offset_tags {
        let arena = Arc::clone(stack.arena());
        NounSpace::from_arenas(Some(Arc::clone(&arena)), Some(arena))
    } else {
        stack.noun_space()
    };

    // NOTE: with_frame() preserves into the previous frame using stack-pointer tags. The
    // `use_offset_tags` parameter controls whether nouns are created in offset form or
    // stack-pointer form during deserialization, before preservation.
    unsafe {
        stack.with_frame(0, |stack: &mut NockStack| {
            *(stack.push::<CueStackEntry>()) =
                CueStackEntry::DestinationPointer(&mut result as *mut Noun);
            loop {
                if stack.stack_is_empty() {
                    break Ok(result);
                }
                let stack_entry = *stack.top::<CueStackEntry>();
                stack.pop::<CueStackEntry>();
                // Capture the destination pointer and pop it off the stack
                match stack_entry {
                    CueStackEntry::DestinationPointer(dest_ptr) => {
                        // 1 bit
                        if next_bit(&mut cursor, buffer) {
                            // 11 tag: backref
                            if next_bit(&mut cursor, buffer) {
                                let mut backref_noun =
                                    Atom::new(stack, rub_backref(&mut cursor, buffer)?).as_noun();
                                *dest_ptr = backref_map
                                    .lookup(stack, &mut backref_noun)
                                    .ok_or(Deterministic(Exit, D(0)))?;
                            } else {
                                // 10 tag: cell
                                let (cell, cell_mem_ptr) = Cell::new_raw_mut(stack);
                                let cell_noun = if use_offset_tags {
                                    let offset = stack.offset_from_ptr(cell_mem_ptr as *const u8);
                                    Cell::from_offset_words(offset).as_noun()
                                } else {
                                    cell.as_noun()
                                };
                                *dest_ptr = cell_noun;
                                // The cell's back-reference id becomes resolvable
                                // only once both children have decoded (the
                                // BackRef entry below inserts it then), matching
                                // the Hoon `++cue` reference semantics. Inserting
                                // here would let a child reference its own
                                // still-incomplete parent, producing a cyclic
                                // noun that every later traversal assumes
                                // cannot exist.
                                *(stack.push()) = CueStackEntry::BackRef(
                                    cursor as u64 - 2,
                                    dest_ptr as *const Noun,
                                );
                                *(stack.push()) =
                                    CueStackEntry::DestinationPointer(&mut (*cell_mem_ptr).tail);
                                *(stack.push()) =
                                    CueStackEntry::DestinationPointer(&mut (*cell_mem_ptr).head);
                            }
                        } else {
                            // 0 tag: atom
                            let backref: u64 = (cursor - 1) as u64;
                            *dest_ptr = rub_atom_internal(
                                stack, &mut cursor, buffer, use_offset_tags, &space,
                            )?
                            .as_noun();
                            let mut backref_atom = Atom::new(stack, backref).as_noun();
                            backref_map.insert(stack, &mut backref_atom, *dest_ptr);
                        }
                    }
                    CueStackEntry::BackRef(backref, noun_ptr) => {
                        let mut backref_atom = Atom::new(stack, backref).as_noun();
                        backref_map.insert(stack, &mut backref_atom, *noun_ptr)
                    }
                }
            }
        })
    }
}

pub fn cue_bitslice(stack: &mut NockStack, buffer: &BitSlice<u64, Lsb0>) -> Result<Noun, Error> {
    cue_bitslice_with_mode(stack, buffer, false)
}

/// Deserialize a noun from an Atom
///
/// This function is a wrapper around cue_bitslice that takes an Atom as input.
///
/// # Arguments
/// * `stack` - A mutable reference to the NockStack
/// * `buffer` - An Atom containing the serialized noun
///
/// # Returns
/// A Result containing either the deserialized Noun or an Error
pub fn cue(stack: &mut NockStack, buffer: Atom) -> Result<Noun, Error> {
    let space = stack.noun_space();
    let buffer_handle = buffer.in_space(&space);
    let buffer_bitslice = buffer_handle.as_bitslice();
    cue_bitslice_with_mode(stack, buffer_bitslice, false)
}

/// Deserialize a noun from a BitSlice.
///
/// Offset tagging is reserved for PMA copy at event boundaries; cue_into_offset
/// returns stack-pointer nouns for now.
pub fn cue_bitslice_into_offset(
    stack: &mut NockStack,
    buffer: &BitSlice<u64, Lsb0>,
) -> Result<Noun, Error> {
    cue_bitslice_with_mode(stack, buffer, false)
}

/// Deserialize a noun from an Atom into offset-tagged form.
pub fn cue_into_offset(stack: &mut NockStack, buffer: Atom) -> Result<Noun, Error> {
    let space = stack.noun_space();
    let buffer_handle = buffer.in_space(&space);
    let buffer_bitslice = buffer_handle.as_bitslice();
    cue_bitslice_into_offset(stack, buffer_bitslice)
}

/// Deserialize a noun from a BitSlice, keeping allocations in stack-pointer form.
///
/// Unlike the regular `cue` function, this does NOT preserve the result to the
/// previous frame, so all nouns remain in stack-pointer form. This is useful
/// for benchmarking `retag_noun_tree` which expects stack-pointer form input.
///
/// WARNING: The result is allocated in the current frame and will be invalid
/// after the frame is popped. Use this only when you need stack-pointer form
/// nouns and will not pop the frame.
pub fn cue_into_stack_pointer_form(stack: &mut NockStack, buffer: Atom) -> Result<Noun, Error> {
    let backref_map = MutHamt::<Noun>::new(stack);
    let mut result = D(0);
    let mut cursor = 0;
    let space = stack.noun_space();
    let buffer_handle = buffer.in_space(&space);
    let buffer_bitslice = buffer_handle.as_bitslice();

    // Manually manage frame without the preserve step
    unsafe {
        stack.frame_push(0);
        *(stack.push::<CueStackEntry>()) =
            CueStackEntry::DestinationPointer(&mut result as *mut Noun);
        let res = loop {
            if stack.stack_is_empty() {
                break Ok(result);
            }
            let stack_entry = *stack.top::<CueStackEntry>();
            stack.pop::<CueStackEntry>();
            match stack_entry {
                CueStackEntry::DestinationPointer(dest_ptr) => {
                    if next_bit(&mut cursor, buffer_bitslice) {
                        if next_bit(&mut cursor, buffer_bitslice) {
                            // 11 tag: backref
                            let mut backref_noun =
                                Atom::new(stack, rub_backref(&mut cursor, buffer_bitslice)?)
                                    .as_noun();
                            *dest_ptr = backref_map
                                .lookup(stack, &mut backref_noun)
                                .ok_or(Deterministic(Exit, D(0)))?;
                        } else {
                            // 10 tag: cell - always use stack-pointer form
                            let (cell, cell_mem_ptr) = Cell::new_raw_mut(stack);
                            *dest_ptr = cell.as_noun();
                            // Register the cell's back-reference id only after
                            // its children decode (the BackRef entry below) —
                            // matching the Hoon `++cue` reference semantics so
                            // a child cannot reference its own incomplete
                            // parent (a cyclic noun).
                            *(stack.push()) =
                                CueStackEntry::BackRef(cursor as u64 - 2, dest_ptr as *const Noun);
                            *(stack.push()) =
                                CueStackEntry::DestinationPointer(&mut (*cell_mem_ptr).tail);
                            *(stack.push()) =
                                CueStackEntry::DestinationPointer(&mut (*cell_mem_ptr).head);
                        }
                    } else {
                        // 0 tag: atom - always use stack-pointer form
                        let backref: u64 = (cursor - 1) as u64;
                        *dest_ptr =
                            rub_atom_internal(stack, &mut cursor, buffer_bitslice, false, &space)?
                                .as_noun();
                        let mut backref_atom = Atom::new(stack, backref).as_noun();
                        backref_map.insert(stack, &mut backref_atom, *dest_ptr);
                    }
                }
                CueStackEntry::BackRef(backref, noun_ptr) => {
                    let mut backref_atom = Atom::new(stack, backref).as_noun();
                    backref_map.insert(stack, &mut backref_atom, *noun_ptr)
                }
            }
        };
        // Pop frame without preserve - nouns stay in stack-pointer form
        stack.frame_pop();
        res
    }
}

/// Get the size in bits of an encoded atom or backref
/// TODO: use first_zero() on a slice of the buffer
fn get_size(cursor: &mut usize, buffer: &BitSlice<u64, Lsb0>) -> Result<usize, Error> {
    let buff_at_cursor = rest_bits(*cursor, buffer);
    let bitsize = buff_at_cursor
        .first_one()
        .ok_or(Deterministic(Exit, D(0)))?;
    if bitsize > usize::BITS as usize {
        return Err(Deterministic(Exit, D(0)));
    }
    if bitsize == 0 {
        *cursor += 1;
        Ok(0)
    } else {
        let mut size: u64 = 0;
        *cursor += bitsize + 1;
        let size_bits = next_up_to_n_bits(cursor, buffer, bitsize - 1);
        if size_bits.len() != bitsize - 1 {
            return Err(Deterministic(Exit, D(0)));
        }
        BitSlice::from_element_mut(&mut size)[0..bitsize - 1].copy_from_bitslice(size_bits);
        Ok((size as usize) + (1 << (bitsize - 1)))
    }
}

/// Length-decode an atom from the buffer
///
/// Corresponds to `++rub` in the hoon stdlib.
///
/// ```hoon
/// ++  rub                                                 ::  length-decode
///   ~/  %rub
///   |=  [a=@ b=@]
///   ^-  [p=@ q=@]
///   =+  ^=  c
///       =+  [c=0 m=(met 0 b)]
///       |-  ?<  (gth c m)
///       ?.  =(0 (cut 0 [(add a c) 1] b))
///         c
///       $(c +(c))
///   ?:  =(0 c)
///     [1 0]
///   =+  d=(add a +(c))
///   =+  e=(add (bex (dec c)) (cut 0 [d (dec c)] b))
///   [(add (add c c) e) (cut 0 [(add d (dec c)) e] b)]
/// ```
fn rub_atom(
    stack: &mut NockStack,
    cursor: &mut usize,
    buffer: &BitSlice<u64, Lsb0>,
) -> Result<Atom, Error> {
    let space = stack.noun_space();
    rub_atom_internal(stack, cursor, buffer, false, &space)
}

fn rub_atom_internal(
    stack: &mut NockStack,
    cursor: &mut usize,
    buffer: &BitSlice<u64, Lsb0>,
    use_offset_tags: bool,
    space: &NounSpace,
) -> Result<Atom, Error> {
    let size = get_size(cursor, buffer)?;
    // A declared size wider than the remaining input can only be a
    // truncated or hostile buffer. Reject before the indirect-atom
    // allocation below, which would otherwise request attacker-sized
    // words on the NockStack (an out-of-memory panic).
    if size > buffer.len().saturating_sub(*cursor) {
        return Err(Deterministic(Exit, D(0)));
    }
    let bits = next_up_to_n_bits(cursor, buffer, size);
    if size == 0 {
        unsafe { Ok(DirectAtom::new_unchecked(0).as_atom()) }
    } else if size < 64 {
        // Fits in a direct atom
        let mut direct_raw = 0;
        BitSlice::from_element_mut(&mut direct_raw)[0..bits.len()].copy_from_bitslice(bits);
        unsafe { Ok(DirectAtom::new_unchecked(direct_raw).as_atom()) }
    } else {
        // Need an indirect atom
        let wordsize = (size + 63) >> 6;
        let (mut atom, slice) = unsafe { IndirectAtom::new_raw_mut_bitslice(stack, wordsize) };
        slice[0..bits.len()].copy_from_bitslice(bits);
        debug_assert!(atom.as_atom().in_space(space).size() > 0);
        if use_offset_tags {
            let offset = stack.offset_from_ptr(unsafe { atom.to_raw_pointer(space) } as *const u8);
            atom = IndirectAtom::from_offset_words(offset);
        }
        unsafe { Ok(atom.normalize_as_atom(space)) }
    }
}

/// Deserialize a backreference from the buffer
fn rub_backref(cursor: &mut usize, buffer: &BitSlice<u64, Lsb0>) -> Result<u64, Error> {
    // TODO: What's size here usually?
    let size = get_size(cursor, buffer)?;
    if size == 0 {
        Ok(0)
    } else if size <= 64 {
        // Reject a truncated value region before slicing; otherwise the
        // range `*cursor..*cursor + size` panics when it runs past the
        // end of the buffer.
        if size > buffer.len().saturating_sub(*cursor) {
            return Err(Deterministic(Exit, D(0)));
        }
        // TODO: Size <= 64, so we can fit the backref in a direct atom?
        let mut backref: u64 = 0;
        BitSlice::from_element_mut(&mut backref)[0..size]
            .copy_from_bitslice(&buffer[*cursor..*cursor + size]);
        *cursor += size;
        Ok(backref)
    } else {
        Err(NonDeterministic(Fail, D(0)))
    }
}

struct JamState<'a> {
    cursor: usize,
    size: usize,
    atom: IndirectAtom,
    slice: &'a mut BitSlice<u64, Lsb0>,
}

/// Serialize a noun into an atom
///
/// Computes a 128-bit structural hash for jam backref deduplication.
///
/// Keying the jam backref table by a 128-bit structural hash instead of 31-bit
/// `mug` eliminates birthday-bound rho-cycle collisions on deep head-nested
/// spines (~20k-46k cells) and mug-collision floods while preserving
/// byte-identical canonical jam output.
#[inline]
fn splitmix64(mut x: u64) -> u64 {
    x = x.wrapping_add(0x9e37_79b9_7f4a_7c15);
    x = (x ^ (x >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
    x = (x ^ (x >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
    x ^ (x >> 31)
}

#[inline]
fn mix_pair_128(tag: u64, a_lo: u64, a_hi: u64, b_lo: u64, b_hi: u64) -> u128 {
    let lo = splitmix64(
        tag ^ splitmix64(a_lo)
            ^ splitmix64(a_hi.rotate_left(17))
            ^ splitmix64(b_lo.wrapping_mul(0xd6e8_feb8_6659_fd93))
            ^ splitmix64(b_hi.rotate_left(31)),
    );
    let hi = splitmix64(
        (tag ^ 0xa076_1d64_78bd_642f)
            ^ splitmix64(a_hi)
            ^ splitmix64(a_lo.rotate_left(23))
            ^ splitmix64(b_hi.wrapping_mul(0xe703_7ed1_a0b4_28db))
            ^ splitmix64(b_lo.rotate_left(41)),
    );
    ((hi as u128) << 64) | (lo as u128)
}

#[inline]
pub fn hash_atom_128(atom: Atom, space: &NounSpace) -> u128 {
    const ATOM_TAG_LO: u64 = 0x6174_6f6d_5f31_3238;
    const ATOM_TAG_HI: u64 = 0x3832_315f_6d6f_7461;
    if let Ok(direct) = atom.as_direct() {
        let val = direct.data();
        return mix_pair_128(ATOM_TAG_LO, val, ATOM_TAG_HI, val.rotate_left(29), 8);
    }
    let handle = atom.in_space(space);
    let bytes = handle.as_ne_bytes();
    let trimmed_len = bytes.iter().rposition(|&b| b != 0).map_or(0, |idx| idx + 1);
    let trimmed = &bytes[..trimmed_len];
    if trimmed.len() <= 8 {
        let mut buf = [0u8; 8];
        buf[..trimmed.len()].copy_from_slice(trimmed);
        let val = u64::from_le_bytes(buf);
        return mix_pair_128(ATOM_TAG_LO, val, ATOM_TAG_HI, val.rotate_left(29), 8);
    }
    let mut lo = ATOM_TAG_LO ^ (trimmed.len() as u64);
    let mut hi = ATOM_TAG_HI ^ ((trimmed.len() as u64).rotate_left(32));
    for chunk in trimmed.chunks(8) {
        let mut buf = [0u8; 8];
        buf[..chunk.len()].copy_from_slice(chunk);
        let word = u64::from_le_bytes(buf);
        lo = splitmix64(lo ^ word);
        hi = splitmix64(hi ^ word.wrapping_mul(0x9e37_79b9_7f4a_7c15));
    }
    ((hi as u128) << 64) | (lo as u128)
}

#[inline]
fn hash_cell_128(head_hash: u128, tail_hash: u128) -> u128 {
    const CELL_TAG: u64 = 0x6365_6c6c_5f31_3238;
    mix_pair_128(
        CELL_TAG,
        head_hash as u64,
        (head_hash >> 64) as u64,
        tail_hash as u64,
        (tail_hash >> 64) as u64,
    )
}

/// Pre-computes 128-bit structural hashes for all allocated nouns reachable
/// from `root` in O(N) iterative post-order, memoized by raw noun word.
pub fn compute_structural_hashes_128(
    root: Noun,
    space: &NounSpace,
) -> std::collections::HashMap<u64, u128> {
    let mut hashes = std::collections::HashMap::<u64, u128>::new();
    let mut work: Vec<(Noun, bool)> = vec![(root, false)];
    while let Some((node, children_done)) = work.pop() {
        let Ok(allocated) = node.as_allocated() else {
            continue;
        };
        let raw = unsafe { node.as_raw() };
        if hashes.contains_key(&raw) {
            continue;
        }
        match allocated.as_either() {
            Left(indirect) => {
                let h = hash_atom_128(indirect.as_atom(), space);
                hashes.insert(raw, h);
            }
            Right(cell) => {
                let cell_handle = cell.in_space(space);
                let head = cell_handle.head().noun();
                let tail = cell_handle.tail().noun();
                if children_done {
                    let h_hash = match head.as_either_atom_cell() {
                        Left(a) if a.as_direct().is_ok() => hash_atom_128(a, space),
                        _ => hashes[&unsafe { head.as_raw() }],
                    };
                    let t_hash = match tail.as_either_atom_cell() {
                        Left(a) if a.as_direct().is_ok() => hash_atom_128(a, space),
                        _ => hashes[&unsafe { tail.as_raw() }],
                    };
                    hashes.insert(raw, hash_cell_128(h_hash, t_hash));
                } else {
                    work.push((node, true));
                    if tail.as_allocated().is_ok()
                        && !hashes.contains_key(&unsafe { tail.as_raw() })
                    {
                        work.push((tail, false));
                    }
                    if head.as_allocated().is_ok()
                        && !hashes.contains_key(&unsafe { head.as_raw() })
                    {
                        work.push((head, false));
                    }
                }
            }
        }
    }
    hashes
}

#[inline]
pub fn lookup_structural_hash_128(
    noun: Noun,
    space: &NounSpace,
    hashes: &std::collections::HashMap<u64, u128>,
) -> u128 {
    match noun.as_either_atom_cell() {
        Left(a) if a.as_direct().is_ok() => hash_atom_128(a, space),
        _ => hashes[&unsafe { noun.as_raw() }],
    }
}

/// Corresponds to ++jam in the hoon stdlib.
///
/// Implements a compact encoding scheme for nouns, with backreferences for shared structures.
pub fn jam(stack: &mut NockStack, noun: Noun) -> Atom {
    let space = stack.noun_space();
    let hashes = compute_structural_hashes_128(noun, &space);
    let mut backref_map: std::collections::HashMap<u128, Vec<(Noun, u64)>> =
        std::collections::HashMap::with_capacity(hashes.len().min(1 << 20));
    let size = 8;
    let (atom, slice) = unsafe { IndirectAtom::new_raw_mut_bitslice(stack, size) };
    let mut state = JamState {
        cursor: 0,
        size,
        atom,
        slice,
    };
    stack.frame_push(0);
    unsafe {
        *(stack.push::<Noun>()) = noun;
    };
    'jam: loop {
        if stack.stack_is_empty() {
            break;
        } else {
            let noun = unsafe { *(stack.top::<Noun>()) };
            let h128 = lookup_structural_hash_128(noun, &space, &hashes);
            if let Some(bucket) = backref_map.get(&h128) {
                if let Some(&(_, backref)) = bucket.iter().find(|(entry_noun, _)| {
                    (unsafe { noun.raw_equals(entry_noun) })
                        || crate::ext::noun_equality(
                            noun.in_space(&space),
                            entry_noun.in_space(&space),
                        )
                }) {
                    match noun.as_either_atom_cell() {
                        Left(atom) => {
                            let atom_size = met0_usize(atom, &space);
                            let backref_size = met0_u64_to_usize(backref);
                            if atom_size <= backref_size {
                                jam_atom(stack, &mut state, atom, &space);
                            } else {
                                jam_backref(stack, &mut state, backref, &space);
                            }
                        }
                        Right(_cell) => {
                            jam_backref(stack, &mut state, backref, &space);
                        }
                    }
                    unsafe {
                        stack.pop::<Noun>();
                    };
                    continue 'jam;
                }
            }
            backref_map
                .entry(h128)
                .or_default()
                .push((noun, state.cursor as u64));
            match noun.as_either_atom_cell() {
                Left(atom) => {
                    jam_atom(stack, &mut state, atom, &space);
                    unsafe {
                        stack.pop::<Noun>();
                    };
                    continue;
                }
                Right(cell) => {
                    jam_cell(stack, &mut state);
                    unsafe {
                        let cell_handle = CellHandle::new(cell, &space);
                        stack.pop::<Noun>();
                        *(stack.push::<Noun>()) = cell_handle.tail().noun();
                        *(stack.push::<Noun>()) = cell_handle.head().noun();
                    };
                    continue;
                }
            }
        }
    }
    unsafe {
        let mut result = state.atom.normalize_as_atom(&space);
        stack.preserve(&mut result);
        stack.frame_pop();
        result
    }
}

/// Serialize an atom into the jam state
fn jam_atom(traversal: &mut NockStack, state: &mut JamState, atom: Atom, space: &NounSpace) {
    loop {
        if state.cursor + 1 > state.slice.len() {
            double_atom_size(traversal, state);
        } else {
            break;
        }
    }
    state.slice.set(state.cursor, false); // 0 tag for atom
    state.cursor += 1;
    loop {
        if let Ok(()) = mat(traversal, state, atom, space) {
            break;
        } else {
            double_atom_size(traversal, state);
        }
    }
}

/// Serialize a cell into the jam state
fn jam_cell(traversal: &mut NockStack, state: &mut JamState) {
    loop {
        if state.cursor + 2 > state.slice.len() {
            double_atom_size(traversal, state);
        } else {
            break;
        }
    }
    state.slice.set(state.cursor, true); // 1 bit
    state.slice.set(state.cursor + 1, false); // 0 bit, forming 10 tag for cell
    state.cursor += 2;
}

/// Serialize a backreference into the jam state
fn jam_backref(traversal: &mut NockStack, state: &mut JamState, backref: u64, space: &NounSpace) {
    loop {
        if state.cursor + 2 > state.slice.len() {
            double_atom_size(traversal, state);
        } else {
            break;
        }
    }
    state.slice.set(state.cursor, true); // 1 bit
    state.slice.set(state.cursor + 1, true); // 1 bit, forming 11 tag for backref
    state.cursor += 2;
    let backref_atom = Atom::new(traversal, backref);
    loop {
        if let Ok(()) = mat(traversal, state, backref_atom, space) {
            break;
        } else {
            double_atom_size(traversal, state);
        }
    }
}

/// Double the size of the atom in the jam state
fn double_atom_size(traversal: &mut NockStack, state: &mut JamState) {
    let new_size = state.size + state.size;
    let (new_atom, new_slice) = unsafe { IndirectAtom::new_raw_mut_bitslice(traversal, new_size) };
    new_slice[0..state.cursor].copy_from_bitslice(&state.slice[0..state.cursor]);
    state.size = new_size;
    state.atom = new_atom;
    state.slice = new_slice;
}

/// Encode an atom's size and value into the jam state
///
/// INVARIANT: mat must not modify state.cursor unless it will also return `Ok(())`
fn mat(
    traversal: &mut NockStack,
    state: &mut JamState,
    atom: Atom,
    space: &NounSpace,
) -> Result<(), ()> {
    let b_atom_size = met0_usize(atom, space);
    let b_atom_size_atom = Atom::new(traversal, b_atom_size as u64);
    if b_atom_size == 0 {
        if state.cursor + 1 > state.slice.len() {
            Err(())
        } else {
            state.slice.set(state.cursor, true);
            state.cursor += 1;
            Ok(())
        }
    } else {
        let c_b_size = met0_usize(b_atom_size_atom, space);
        if state.cursor + c_b_size + c_b_size + b_atom_size > state.slice.len() {
            Err(())
        } else {
            state.slice[state.cursor..state.cursor + c_b_size].fill(false); // a 0 bit for each bit in the atom size
            state.slice.set(state.cursor + c_b_size, true); // a terminating 1 bit
            state.slice[state.cursor + c_b_size + 1..state.cursor + c_b_size + c_b_size]
                .copy_from_bitslice(
                    &b_atom_size_atom.in_space(space).as_bitslice()[0..c_b_size - 1],
                ); // the atom size excepting the most significant 1 (since we know where that is from the size-of-the-size)
            state.slice[state.cursor + c_b_size + c_b_size
                ..state.cursor + c_b_size + c_b_size + b_atom_size]
                .copy_from_bitslice(&atom.in_space(space).as_bitslice()[0..b_atom_size]);
            state.cursor += c_b_size + c_b_size + b_atom_size;
            Ok(())
        }
    }
}

#[cfg(test)]
mod tests {

    use std::mem::size_of;
    use std::panic::{catch_unwind, AssertUnwindSafe};

    use rand::prelude::*;

    use super::*;
    use crate::jets::util::test::assert_noun_eq;
    use crate::mem::{NockStack, NOCK_STACK_SIZE, NOCK_STACK_SIZE_TINY};
    use crate::noun::{AllocLocation, Atom, Cell, CellMemory, Noun};
    fn setup_stack() -> NockStack {
        NockStack::new(NOCK_STACK_SIZE, 0)
    }

    #[test]
    #[cfg_attr(miri, ignore)]
    fn test_jam_cue_atom() {
        let mut stack = setup_stack();
        let atom = Atom::new(&mut stack, 42);
        let jammed = jam(&mut stack, atom.as_noun());
        let cued = cue(&mut stack, jammed).unwrap_or_else(|err| {
            panic!(
                "Panicked with {err:?} at {}:{} (git sha: {:?})",
                file!(),
                line!(),
                option_env!("GIT_SHA")
            )
        });
        assert_noun_eq(&mut stack, cued, atom.as_noun());
    }

    #[test]
    #[cfg_attr(miri, ignore)]
    fn test_jam_cue_into_offset_atom() {
        let mut stack = setup_stack();
        let atom = Atom::new(&mut stack, 42);
        let jammed = jam(&mut stack, atom.as_noun());
        let cued = cue_into_offset(&mut stack, jammed).unwrap_or_else(|err| {
            panic!(
                "Panicked with {err:?} at {}:{} (git sha: {:?})",
                file!(),
                line!(),
                option_env!("GIT_SHA")
            )
        });
        assert_noun_eq(&mut stack, cued, atom.as_noun());
    }

    #[test]
    #[cfg_attr(miri, ignore)]
    fn test_jam_cue_cell() {
        let mut stack = setup_stack();
        let n1 = Atom::new(&mut stack, 1).as_noun();
        let n2 = Atom::new(&mut stack, 2).as_noun();
        let cell = Cell::new(&mut stack, n1, n2).as_noun();
        let jammed = jam(&mut stack, cell);
        let cued = cue(&mut stack, jammed).unwrap_or_else(|err| {
            panic!(
                "Panicked with {err:?} at {}:{} (git sha: {:?})",
                file!(),
                line!(),
                option_env!("GIT_SHA")
            )
        });
        assert_noun_eq(&mut stack, cued, cell);
    }

    #[test]
    #[cfg_attr(miri, ignore)]
    fn test_jam_cue_into_offset_cell() {
        let mut stack = setup_stack();
        let n1 = Atom::new(&mut stack, 1).as_noun();
        let n2 = Atom::new(&mut stack, 2).as_noun();
        let cell = Cell::new(&mut stack, n1, n2).as_noun();
        let jammed = jam(&mut stack, cell);
        let cued = cue_into_offset(&mut stack, jammed).unwrap_or_else(|err| {
            panic!(
                "Panicked with {err:?} at {}:{} (git sha: {:?})",
                file!(),
                line!(),
                option_env!("GIT_SHA")
            )
        });
        assert_noun_eq(&mut stack, cued, cell);
    }

    #[test]
    #[cfg_attr(miri, ignore)]
    fn test_jam_cue_nested_cell() {
        let mut stack = setup_stack();
        let n3 = Atom::new(&mut stack, 3).as_noun();
        let n4 = Atom::new(&mut stack, 4).as_noun();
        let inner_cell = Cell::new(&mut stack, n3, n4);
        let n1 = Atom::new(&mut stack, 1).as_noun();
        let outer_cell = Cell::new(&mut stack, n1, inner_cell.as_noun());
        let jammed = jam(&mut stack, outer_cell.as_noun());
        let cued = cue(&mut stack, jammed).unwrap_or_else(|err| {
            panic!(
                "Panicked with {err:?} at {}:{} (git sha: {:?})",
                file!(),
                line!(),
                option_env!("GIT_SHA")
            )
        });
        assert_noun_eq(&mut stack, cued, outer_cell.as_noun());
    }

    #[test]
    #[cfg_attr(miri, ignore)]
    fn test_jam_cue_into_offset_nested_cell() {
        let mut stack = setup_stack();
        let n3 = Atom::new(&mut stack, 3).as_noun();
        let n4 = Atom::new(&mut stack, 4).as_noun();
        let inner_cell = Cell::new(&mut stack, n3, n4);
        let n1 = Atom::new(&mut stack, 1).as_noun();
        let outer_cell = Cell::new(&mut stack, n1, inner_cell.as_noun());
        let jammed = jam(&mut stack, outer_cell.as_noun());
        let cued = cue_into_offset(&mut stack, jammed).unwrap_or_else(|err| {
            panic!(
                "Panicked with {err:?} at {}:{} (git sha: {:?})",
                file!(),
                line!(),
                option_env!("GIT_SHA")
            )
        });
        assert_noun_eq(&mut stack, cued, outer_cell.as_noun());
    }

    #[test]
    #[cfg_attr(miri, ignore)]
    fn test_jam_cue_shared_structure() {
        let mut stack = setup_stack();
        let shared_atom = Atom::new(&mut stack, 42);
        let cell = Cell::new(&mut stack, shared_atom.as_noun(), shared_atom.as_noun());
        let jammed = jam(&mut stack, cell.as_noun());
        let cued = cue(&mut stack, jammed).unwrap_or_else(|err| {
            panic!(
                "Panicked with {err:?} at {}:{} (git sha: {:?})",
                file!(),
                line!(),
                option_env!("GIT_SHA")
            )
        });
        assert_noun_eq(&mut stack, cued, cell.as_noun());
    }

    #[test]
    #[cfg_attr(miri, ignore)]
    fn test_jam_cue_into_offset_shared_structure() {
        let mut stack = setup_stack();
        let shared_atom = Atom::new(&mut stack, 42);
        let cell = Cell::new(&mut stack, shared_atom.as_noun(), shared_atom.as_noun());
        let jammed = jam(&mut stack, cell.as_noun());
        let cued = cue_into_offset(&mut stack, jammed).unwrap_or_else(|err| {
            panic!(
                "Panicked with {err:?} at {}:{} (git sha: {:?})",
                file!(),
                line!(),
                option_env!("GIT_SHA")
            )
        });
        assert_noun_eq(&mut stack, cued, cell.as_noun());
    }

    #[test]
    #[cfg_attr(miri, ignore)]
    fn test_jam_cue_large_atom() {
        let mut stack = setup_stack();
        let large_atom = Atom::new(&mut stack, u64::MAX);
        let jammed = jam(&mut stack, large_atom.as_noun());
        let cued = cue(&mut stack, jammed).unwrap_or_else(|err| {
            panic!(
                "Panicked with {err:?} at {}:{} (git sha: {:?})",
                file!(),
                line!(),
                option_env!("GIT_SHA")
            )
        });
        assert_noun_eq(&mut stack, cued, large_atom.as_noun());
    }

    #[test]
    #[cfg_attr(miri, ignore)]
    fn test_jam_cue_into_offset_large_atom() {
        let mut stack = setup_stack();
        let large_atom = Atom::new(&mut stack, u64::MAX);
        let jammed = jam(&mut stack, large_atom.as_noun());
        let cued = cue_into_offset(&mut stack, jammed).unwrap_or_else(|err| {
            panic!(
                "Panicked with {err:?} at {}:{} (git sha: {:?})",
                file!(),
                line!(),
                option_env!("GIT_SHA")
            )
        });
        assert_noun_eq(&mut stack, cued, large_atom.as_noun());
    }

    #[test]
    #[cfg_attr(miri, ignore)]
    fn test_jam_cue_empty_atom() {
        let mut stack = setup_stack();
        let empty_atom = Atom::new(&mut stack, 0);
        let jammed = jam(&mut stack, empty_atom.as_noun());
        let cued = cue(&mut stack, jammed).unwrap_or_else(|err| {
            panic!(
                "Panicked with {err:?} at {}:{} (git sha: {:?})",
                file!(),
                line!(),
                option_env!("GIT_SHA")
            )
        });
        assert_noun_eq(&mut stack, cued, empty_atom.as_noun());
    }

    #[test]
    #[cfg_attr(miri, ignore)]
    fn test_jam_cue_into_offset_empty_atom() {
        let mut stack = setup_stack();
        let empty_atom = Atom::new(&mut stack, 0);
        let jammed = jam(&mut stack, empty_atom.as_noun());
        let cued = cue_into_offset(&mut stack, jammed).unwrap_or_else(|err| {
            panic!(
                "Panicked with {err:?} at {}:{} (git sha: {:?})",
                file!(),
                line!(),
                option_env!("GIT_SHA")
            )
        });
        assert_noun_eq(&mut stack, cued, empty_atom.as_noun());
    }

    #[test]
    #[cfg_attr(miri, ignore)]
    fn test_jam_cue_complex_structure() {
        let mut stack = setup_stack();
        let atom1 = Atom::new(&mut stack, 1);
        let atom2 = Atom::new(&mut stack, 2);
        let cell1 = Cell::new(&mut stack, atom1.as_noun(), atom2.as_noun());
        let cell2 = Cell::new(&mut stack, cell1.as_noun(), atom2.as_noun());
        let cell3 = Cell::new(&mut stack, cell2.as_noun(), cell1.as_noun());
        let jammed = jam(&mut stack, cell3.as_noun());
        let cued = cue(&mut stack, jammed).unwrap_or_else(|err| {
            panic!(
                "Panicked with {err:?} at {}:{} (git sha: {:?})",
                file!(),
                line!(),
                option_env!("GIT_SHA")
            )
        });
        assert_noun_eq(&mut stack, cued, cell3.as_noun());
    }

    #[test]
    #[cfg_attr(miri, ignore)]
    fn test_jam_cue_into_offset_complex_structure() {
        let mut stack = setup_stack();
        let atom1 = Atom::new(&mut stack, 1);
        let atom2 = Atom::new(&mut stack, 2);
        let cell1 = Cell::new(&mut stack, atom1.as_noun(), atom2.as_noun());
        let cell2 = Cell::new(&mut stack, cell1.as_noun(), atom2.as_noun());
        let cell3 = Cell::new(&mut stack, cell2.as_noun(), cell1.as_noun());
        let jammed = jam(&mut stack, cell3.as_noun());
        let cued = cue_into_offset(&mut stack, jammed).unwrap_or_else(|err| {
            panic!(
                "Panicked with {err:?} at {}:{} (git sha: {:?})",
                file!(),
                line!(),
                option_env!("GIT_SHA")
            )
        });
        assert_noun_eq(&mut stack, cued, cell3.as_noun());
    }

    #[test]
    #[cfg_attr(miri, ignore)]
    fn test_cue_invalid_input() {
        let mut stack = setup_stack();
        let invalid_atom = Atom::new(&mut stack, 0b11); // Invalid tag
        let result = cue(&mut stack, invalid_atom);
        assert!(result.is_err());
    }

    #[test]
    #[cfg_attr(miri, ignore)]
    fn test_cue_rejects_oversized_size_prefix() {
        use crate::ext::AtomExt;

        let mut stack = setup_stack();
        let mut payload = [0; 18];
        payload[8] = 0x04;
        let jammed = Atom::from_bytes(&mut stack, &payload);

        assert!(cue(&mut stack, jammed).is_err());
    }

    #[test]
    #[cfg_attr(miri, ignore)]
    fn test_cue_rejects_declared_atom_wider_than_buffer_without_allocating() {
        use crate::ext::AtomExt;

        // Atom tag (0), then a size prefix declaring 2^63-1 bits (63
        // zero bits, delimiter, 62 one bits) in an 18-byte payload.
        // Before the remaining-input bound this reached
        // `IndirectAtom::new_raw_mut_bitslice` with 2^57 words and
        // panicked with a NockStack out-of-memory.
        let mut stack = setup_stack();
        let mut payload = [0u8; 18];
        payload[8..15].fill(0xFF);
        payload[15] = 0x3F;
        let jammed = Atom::from_bytes(&mut stack, &payload);

        let result = catch_unwind(AssertUnwindSafe(|| cue(&mut stack, jammed)));
        assert!(result.is_ok(), "cue must not panic on a huge declared atom");
        assert!(result.expect("catch_unwind result").is_err());
    }

    #[test]
    #[cfg_attr(miri, ignore)]
    fn test_cue_rejects_truncated_backref_value_without_panicking() {
        use crate::ext::AtomExt;

        // Backref tag (11), then a size prefix declaring 63 bits (6
        // zero bits, delimiter, 5 one bits) with only 55 bits left in
        // the 64-bit word. Before the remaining-input bound the
        // value-region slice `*cursor..*cursor + size` panicked with
        // an out-of-range range.
        let mut stack = setup_stack();
        let payload = [0x03u8, 0x3F, 0, 0, 0, 0, 0, 0];
        let jammed = Atom::from_bytes(&mut stack, &payload);

        let result = catch_unwind(AssertUnwindSafe(|| cue(&mut stack, jammed)));
        assert!(result.is_ok(), "cue must not panic on a truncated backref");
        assert!(result.expect("catch_unwind result").is_err());
    }

    #[test]
    #[cfg_attr(miri, ignore)]
    fn test_cue_into_offset_invalid_input() {
        let mut stack = setup_stack();
        let invalid_atom = Atom::new(&mut stack, 0b11); // Invalid tag
        let result = cue_into_offset(&mut stack, invalid_atom);
        assert!(result.is_err());
    }

    #[test]
    #[cfg_attr(miri, ignore)]
    fn test_jam_cue_roundtrip_property() {
        let rng = StdRng::seed_from_u64(1);
        let depth = 9;
        println!("Testing noun with depth: {}", depth);

        let mut stack = setup_stack();
        let space = stack.noun_space();
        let mut rng_clone = rng.clone();
        let (original, total_size) = generate_deeply_nested_noun(&mut stack, depth, &mut rng_clone);

        println!(
            "Total size of all generated nouns: {:.2} KB",
            total_size as f64 / 1024.0
        );
        println!(
            "Original size: {:.2} KB",
            original.mass(&space) as f64 / 1024.0
        );
        let jammed = jam(&mut stack, original);

        println!(
            "Jammed size: {:.2} KB",
            jammed.as_noun().mass(&space) as f64 / 1024.0
        );
        let cued = cue(&mut stack, jammed).unwrap_or_else(|err| {
            panic!(
                "Panicked with {err:?} at {}:{} (git sha: {:?})",
                file!(),
                line!(),
                option_env!("GIT_SHA")
            )
        });
        println!("Cued size: {:.2} KB", cued.mass(&space) as f64 / 1024.0);

        assert_noun_eq(&mut stack, cued, original);
    }
    #[test]
    #[cfg_attr(miri, ignore)]
    fn cue_rejects_self_referencing_backref() {
        use crate::ext::AtomExt;

        // Self-referencing back-references must be rejected consistently by
        // both cue forms.
        let mut stack = setup_stack();
        let jammed = Atom::from_bytes(&mut stack, &[0x5D]);

        assert!(
            cue(&mut stack, jammed).is_err(),
            "a self-referencing backref must be rejected, not decoded cyclically"
        );

        let mut stack = setup_stack();
        let jammed = Atom::from_bytes(&mut stack, &[0x5D]);
        assert!(
            cue_into_stack_pointer_form(&mut stack, jammed).is_err(),
            "stack-pointer-form cue must reject the same self-reference"
        );
    }

    #[test]
    #[cfg_attr(miri, ignore)]
    fn test_jam_cue_into_offset_roundtrip_property() {
        let rng = StdRng::seed_from_u64(1);
        let depth = 9;
        println!("Testing noun with depth: {}", depth);

        let mut stack = setup_stack();
        let space = stack.noun_space();
        let mut rng_clone = rng.clone();
        let (original, total_size) = generate_deeply_nested_noun(&mut stack, depth, &mut rng_clone);

        println!(
            "Total size of all generated nouns: {:.2} KB",
            total_size as f64 / 1024.0
        );
        println!(
            "Original size: {:.2} KB",
            original.mass(&space) as f64 / 1024.0
        );
        let jammed = jam(&mut stack, original);
        println!(
            "Jammed size: {:.2} KB",
            jammed.as_noun().mass(&space) as f64 / 1024.0
        );
        let cued = cue_into_offset(&mut stack, jammed).unwrap_or_else(|err| {
            panic!(
                "Panicked with {err:?} at {}:{} (git sha: {:?})",
                file!(),
                line!(),
                option_env!("GIT_SHA")
            )
        });
        println!("Cued size: {:.2} KB", cued.mass(&space) as f64 / 1024.0);

        assert_noun_eq(&mut stack, cued, original);
    }

    // FIXME: why is bits unused?
    #[allow(clippy::only_used_in_recursion)]
    fn generate_random_noun(stack: &mut NockStack, bits: usize, rng: &mut StdRng) -> (Noun, usize) {
        const MAX_DEPTH: usize = 100; // Adjust this value as needed
        fn inner(
            stack: &mut NockStack,
            bits: usize,
            rng: &mut StdRng,
            depth: usize,
            accumulated_size: usize,
        ) -> (Noun, usize) {
            let space = stack.noun_space();
            let mut done = false;
            if depth >= MAX_DEPTH || stack.size() < 1024 || accumulated_size > stack.size() - 1024 {
                // println!("Done at depth and size: {} {:.2} KB", depth, accumulated_size as f64 / 1024.0);
                done = true;
            }

            let result = if rng.random_bool(0.5) || done {
                let value = rng.random::<u64>();
                let atom = Atom::new(stack, value);
                let noun = atom.as_noun();
                (noun, accumulated_size + noun.mass(&space))
            } else {
                let (left, left_size) = inner(stack, bits / 2, rng, depth + 1, accumulated_size);
                let (right, _) = inner(stack, bits / 2, rng, depth + 1, left_size);

                let cell = Cell::new(stack, left, right);
                let noun = cell.as_noun();
                (noun, noun.mass(&space))
            };

            if space_needed_noun(result.0, stack) > stack.size() {
                eprintln!(
                    "Stack size exceeded with noun size {:.2} KB",
                    result.0.mass(&space) as f64 / 1024.0
                );
                unsafe {
                    let top_noun = *stack.top::<Noun>();
                    (top_noun, result.1)
                }
            } else {
                result
            }
        }

        inner(stack, bits, rng, 0, 0)
    }

    fn space_needed_noun(noun: Noun, stack: &mut NockStack) -> usize {
        unsafe {
            stack.with_frame(0, |stack| {
                *(stack.push::<Noun>()) = noun;
                let space = stack.noun_space();
                let mut size = 0;
                while !stack.stack_is_empty() {
                    let noun = *(stack.top::<Noun>());
                    stack.pop::<Noun>();
                    match noun.as_either_atom_cell() {
                        Left(atom) => match atom.as_either() {
                            Left(_) => {}
                            Right(indirect) => {
                                size += indirect.raw_size(&space);
                            }
                        },
                        Right(cell) => {
                            size += size_of::<CellMemory>();
                            let cell_handle = CellHandle::new(cell, &space);
                            *(stack.push::<Noun>()) = cell_handle.tail().noun();
                            *(stack.push::<Noun>()) = cell_handle.head().noun();
                        }
                    }
                }
                size
            })
        }
    }

    fn generate_deeply_nested_noun(
        stack: &mut NockStack,
        depth: usize,
        rng: &mut StdRng,
    ) -> (Noun, usize) {
        if depth == 0 {
            let (noun, size) = generate_random_noun(stack, 100, rng);
            (noun, size)
        } else {
            let (left, left_size) = generate_deeply_nested_noun(stack, depth - 1, rng);
            let (right, right_size) = generate_deeply_nested_noun(stack, depth - 1, rng);
            let cell = Cell::new(stack, left, right);
            let noun = cell.as_noun();
            let space = stack.noun_space();
            let total_size = left_size + right_size + noun.mass(&space);

            if { space_needed_noun(noun, stack) } > stack.size() {
                eprintln!(
                    "Stack size exceeded at depth {} with noun size {:.2} KB",
                    depth,
                    noun.mass(&space) as f64 / 1024.0
                );
                unsafe {
                    let top_noun = *stack.top::<Noun>();
                    (top_noun, total_size)
                }
            } else {
                // println!("Size: {:.2} KB, depth: {}", noun.mass(&space) as f64 / 1024.0, depth);
                (noun, total_size)
            }
        }
    }

    #[test]
    #[cfg_attr(miri, ignore)]
    fn test_cue_invalid_backreference() {
        std::env::set_var("RUST_BACKTRACE", "full");

        let mut stack = setup_stack();
        let invalid_atom = Atom::new(&mut stack, 0b11); // Invalid atom representation
        let result = cue(&mut stack, invalid_atom);

        assert!(result.is_err());
        if let Err(e) = result {
            println!("Error: {:?}", e);
            assert!(matches!(e, Error::Deterministic(_, _)));
        }
    }

    #[test]
    #[cfg_attr(miri, ignore)]
    fn test_cue_into_offset_invalid_backreference() {
        std::env::set_var("RUST_BACKTRACE", "full");

        let mut stack = setup_stack();
        let invalid_atom = Atom::new(&mut stack, 0b11); // Invalid atom representation
        let result = cue_into_offset(&mut stack, invalid_atom);

        assert!(result.is_err());
        if let Err(e) = result {
            println!("Error: {:?}", e);
            assert!(matches!(e, Error::Deterministic(_, _)));
        }
    }

    #[ignore] // We will put this back when we have proper error catching
    #[test]
    fn test_cue_nondeterministic_error() {
        let mut big_stack = NockStack::new(NOCK_STACK_SIZE, 0);

        let mut rng = StdRng::seed_from_u64(1);

        // Create an atom with a very large value to potentially cause overflow
        let (large_atom, _) = generate_deeply_nested_noun(&mut big_stack, 5, &mut rng);

        // Attempt to jam and then cue the large atom in the big stack
        let jammed = jam(&mut big_stack, large_atom);
        let jam_space = big_stack.noun_space();

        // make a smaller stack to try to cause a nondeterministic error
        // NOTE: if the stack is big enough to fit the jammed atom, cue panics
        let mut stack = NockStack::new(jammed.as_noun().mass(&jam_space) / 2_usize, 0);

        // Attempt to cue the jammed noun with limited stack space
        let result: Result<(), Error> = match cue(&mut stack, jammed) {
            Ok(_res) => {
                panic!("Unexpected success: cue operation did not fail");
            }
            Err(e) => Err(e),
        };

        // Check if we got a nondeterministic error
        println!("Result: {:?}", result);
        assert!(result.is_err());
        if let Err(e) = result {
            assert!(matches!(e, Error::NonDeterministic(_, _)));
            println!("got expected error: {:?}", e);
        }
    }

    #[ignore] // We will put this back when we have proper error catching
    #[test]
    fn test_cue_into_offset_nondeterministic_error() {
        let mut big_stack = NockStack::new(NOCK_STACK_SIZE, 0);

        let mut rng = StdRng::seed_from_u64(1);

        // Create an atom with a very large value to potentially cause overflow
        let (large_atom, _) = generate_deeply_nested_noun(&mut big_stack, 5, &mut rng);

        // Attempt to jam and then cue the large atom in the big stack
        let jammed = jam(&mut big_stack, large_atom);
        let jam_space = big_stack.noun_space();

        // make a smaller stack to try to cause a nondeterministic error
        // NOTE: if the stack is big enough to fit the jammed atom, cue panics
        let mut stack = NockStack::new(jammed.as_noun().mass(&jam_space) / 2_usize, 0);

        // Attempt to cue the jammed noun with limited stack space
        let result: Result<(), Error> = match cue_into_offset(&mut stack, jammed) {
            Ok(_res) => {
                panic!("Unexpected success: cue operation did not fail");
            }
            Err(e) => Err(e),
        };

        // Check if we got a nondeterministic error
        println!("Result: {:?}", result);
        assert!(result.is_err());
        if let Err(e) = result {
            assert!(matches!(e, Error::NonDeterministic(_, _)));
            println!("got expected error: {:?}", e);
        }
    }

    #[test]
    #[cfg_attr(miri, ignore)]
    fn test_cell_construction() {
        let mut stack = setup_stack();
        let space = stack.noun_space();
        let (cell, cell_mem_ptr) = unsafe { Cell::new_raw_mut(&mut stack) };
        unsafe { assert!(std::ptr::eq(cell_mem_ptr, cell.to_raw_pointer(&space))) };
    }

    /// Helper to check if a noun tree is entirely in stack-pointer form
    fn is_entirely_stack_pointer_form(stack: &NockStack, root: Noun) -> bool {
        use std::collections::HashSet;
        let space = stack.noun_space();
        let mut work: Vec<Noun> = Vec::with_capacity(32);
        let mut visited: HashSet<u64> = HashSet::new();
        work.push(root);

        while let Some(noun) = work.pop() {
            if noun.is_direct() {
                continue;
            }
            let raw = unsafe { noun.as_raw() };
            if !visited.insert(raw) {
                continue;
            }
            if noun.is_allocated()
                && !matches!(
                    noun.in_space(&space).allocated_location(),
                    Some(AllocLocation::Stack)
                )
            {
                return false;
            }
            if let Ok(cell) = noun.in_space(&space).as_cell() {
                work.push(cell.head().noun());
                work.push(cell.tail().noun());
            }
        }
        true
    }

    /// Helper to check if a noun tree is entirely in offset form
    fn is_entirely_offset_form(stack: &NockStack, root: Noun) -> bool {
        use std::collections::HashSet;
        let space = stack.noun_space();
        let mut work: Vec<Noun> = Vec::with_capacity(32);
        let mut visited: HashSet<u64> = HashSet::new();
        work.push(root);

        while let Some(noun) = work.pop() {
            if noun.is_direct() {
                continue;
            }
            let raw = unsafe { noun.as_raw() };
            if !visited.insert(raw) {
                continue;
            }
            if noun.is_allocated()
                && matches!(
                    noun.in_space(&space).allocated_location(),
                    Some(AllocLocation::Stack)
                )
            {
                return false;
            }
            if let Ok(cell) = noun.in_space(&space).as_cell() {
                work.push(cell.head().noun());
                work.push(cell.tail().noun());
            }
        }
        true
    }

    /// Test that cue() produces stack-pointer-form nouns.
    #[test]
    #[cfg_attr(miri, ignore)]
    fn test_cue_produces_stack_pointer_form() {
        let mut stack = setup_stack();

        // Create a simple cell [1 2]
        let head = D(1);
        let tail = D(2);
        let cell = Cell::new(&mut stack, head, tail);

        // Jam it
        let jammed = jam(&mut stack, cell.as_noun());

        // Cue it back using regular cue (which internally uses use_offset_tags=false)
        let cued = cue(&mut stack, jammed).expect("cue should succeed");

        // The result should be in stack-pointer form
        assert!(
            is_entirely_stack_pointer_form(&stack, cued),
            "cue() should produce stack-pointer-form nouns"
        );
    }

    /// Test that cue_into_offset() returns stack-pointer-form nouns after preserve
    #[test]
    #[cfg_attr(miri, ignore)]
    fn test_cue_into_offset_produces_stack_pointer_form() {
        let mut stack = setup_stack();

        // Create a simple cell [1 2]
        let head = D(1);
        let tail = D(2);
        let cell = Cell::new(&mut stack, head, tail);

        // Jam it
        let jammed = jam(&mut stack, cell.as_noun());

        // Cue it back using cue_into_offset
        let cued = cue_into_offset(&mut stack, jammed).expect("cue_into_offset should succeed");

        // The result should be in stack-pointer form
        assert!(
            is_entirely_stack_pointer_form(&stack, cued),
            "cue_into_offset() should produce stack-pointer-form nouns after preserve"
        );
    }

    /// Test that cue_into_stack_pointer_form() produces stack-pointer-form nouns
    #[test]
    #[cfg_attr(miri, ignore)]
    fn test_cue_into_stack_pointer_form_produces_stack_pointer_form() {
        let mut stack = setup_stack();

        // Create a simple cell [1 2]
        let head = D(1);
        let tail = D(2);
        let cell = Cell::new(&mut stack, head, tail);

        // Jam it
        let jammed = jam(&mut stack, cell.as_noun());

        // Cue it back using cue_into_stack_pointer_form
        let cued = cue_into_stack_pointer_form(&mut stack, jammed)
            .expect("cue_into_stack_pointer_form should succeed");

        // The result should be in stack-pointer form
        assert!(
            is_entirely_stack_pointer_form(&stack, cued),
            "cue_into_stack_pointer_form() should produce stack-pointer-form nouns"
        );
    }

    /// Test with a more complex structure including indirect atoms
    #[test]
    #[cfg_attr(miri, ignore)]
    fn test_cue_tagging_with_indirect_atoms() {
        let mut stack = setup_stack();

        // Create a structure with an indirect atom (value > DIRECT_MAX)
        let big_value: u64 = 0x8000_0000_0000_0000; // This requires indirect representation
        let indirect_atom = unsafe { IndirectAtom::new_raw(&mut stack, 1, &big_value) };
        let cell = Cell::new(&mut stack, indirect_atom.as_noun(), D(42));

        // Jam it
        let jammed = jam(&mut stack, cell.as_noun());

        // Test cue() produces stack-pointer form
        let cued_stack = cue(&mut stack, jammed).expect("cue should succeed");
        assert!(
            is_entirely_stack_pointer_form(&stack, cued_stack),
            "cue() should produce stack-pointer-form nouns even with indirect atoms"
        );

        // Test cue_into_stack_pointer_form() produces stack-pointer form
        let cued_stack = cue_into_stack_pointer_form(&mut stack, jammed)
            .expect("cue_into_stack_pointer_form should succeed");
        assert!(
            is_entirely_stack_pointer_form(&stack, cued_stack),
            "cue_into_stack_pointer_form() should produce stack-pointer-form nouns with indirect atoms"
        );
    }

    /// Helper to count stack-pointer and offset form nouns
    fn count_noun_tagging(stack: &NockStack, root: Noun) -> (usize, usize) {
        use std::collections::HashSet;
        let space = stack.noun_space();
        let mut work: Vec<Noun> = Vec::with_capacity(32);
        let mut visited: HashSet<u64> = HashSet::new();
        let mut stack_pointer_count = 0usize;
        let mut offset_count = 0usize;
        work.push(root);

        while let Some(noun) = work.pop() {
            if noun.is_direct() {
                continue;
            }
            let raw = unsafe { noun.as_raw() };
            if !visited.insert(raw) {
                continue;
            }
            if noun.is_allocated() {
                if matches!(
                    noun.in_space(&space).allocated_location(),
                    Some(AllocLocation::Stack)
                ) {
                    stack_pointer_count += 1;
                } else {
                    offset_count += 1;
                }
            }
            if let Ok(cell) = noun.in_space(&space).as_cell() {
                work.push(cell.head().noun());
                work.push(cell.tail().noun());
            }
        }
        (stack_pointer_count, offset_count)
    }

    /// Test with structural sharing (backrefs)
    #[test]
    #[cfg_attr(miri, ignore)]
    fn test_cue_tagging_with_backrefs() {
        let mut stack = setup_stack();

        // Create a structure with sharing: [[1 2] [1 2]]
        // The inner [1 2] should be shared via backref
        let inner = Cell::new(&mut stack, D(1), D(2));
        let outer = Cell::new(&mut stack, inner.as_noun(), inner.as_noun());

        // Jam it (this will use backrefs for the shared inner cell)
        let jammed = jam(&mut stack, outer.as_noun());

        // Test cue() - check what tagging we get
        let cued_offset = cue(&mut stack, jammed).expect("cue should succeed");
        let (stack_count, offset_count) = count_noun_tagging(&stack, cued_offset);
        println!(
            "cue() with backrefs: {} stack-pointer, {} offset",
            stack_count, offset_count
        );
        // Note: Due to how preserve works with backrefs, we might get mixed results
        // The important thing is that the structure is valid and can be traversed

        // Test cue_into_stack_pointer_form() produces stack-pointer form
        let cued_stack = cue_into_stack_pointer_form(&mut stack, jammed)
            .expect("cue_into_stack_pointer_form should succeed");
        let (stack_count2, offset_count2) = count_noun_tagging(&stack, cued_stack);
        println!(
            "cue_into_stack_pointer_form() with backrefs: {} stack-pointer, {} offset",
            stack_count2, offset_count2
        );
        assert!(
            is_entirely_stack_pointer_form(&stack, cued_stack),
            "cue_into_stack_pointer_form() should produce stack-pointer-form nouns with backrefs, \
             but got {} stack-pointer and {} offset",
            stack_count2,
            offset_count2
        );
    }

    #[test]
    #[cfg_attr(miri, ignore = "memfd_create unsupported in Miri")]
    fn test_cyclic_structure() {
        use bitvec::prelude::*;

        let mut stack = NockStack::new(NOCK_STACK_SIZE_TINY, 0);

        // Create a jammed representation of a cyclic structure
        // [0 *] where * refers back to the entire cell, i.e. 0b11110001
        let mut jammed = BitVec::<u64, Lsb0>::new();
        jammed.extend_from_bitslice(bits![u64, Lsb0; 1, 1, 1]); // Backref to the entire structure
        jammed.extend_from_bitslice(bits![u64, Lsb0; 1, 0, 0]); // Atom 0
        jammed.extend_from_bitslice(bits![u64, Lsb0; 0, 1]); // Cell

        let bitslice = jammed.as_bitslice();

        let result = cue_bitslice(&mut stack, bitslice);
        assert!(
            result.is_err(),
            "Expected error due to cyclic structure, but cue_bitslice completed successfully"
        );
    }

    #[test]
    #[cfg_attr(miri, ignore = "memfd_create unsupported in Miri")]
    fn jam_head_nested_spine_is_linear_time() {
        let mut stack = NockStack::new(1 << 27, 0);
        let depth = 40_000usize;
        let mut noun = D(0);
        for _ in 0..depth {
            noun = Cell::new(&mut stack, noun, D(0)).as_noun();
        }
        let start = std::time::Instant::now();
        let jammed = jam(&mut stack, noun);
        let elapsed = start.elapsed();
        eprintln!("nockvm::jam depth={depth} elapsed={elapsed:?}");
        assert!(
            elapsed < std::time::Duration::from_secs(2),
            "nockvm::jam on {depth}-deep head-nested spine took {elapsed:?} (quadratic blowup)"
        );
        let cued = cue(&mut stack, jammed).expect("cue should roundtrip");
        let space = stack.noun_space();
        assert!(crate::ext::noun_equality(
            noun.in_space(&space),
            cued.in_space(&space)
        ));
    }

    #[test]
    #[cfg_attr(miri, ignore = "memfd_create unsupported in Miri")]
    fn jam_deduplicates_pointer_distinct_indirect_atoms_and_shared_dags() {
        use crate::ext::AtomExt;
        let mut stack = NockStack::new(1 << 24, 0);
        let payload = [0xcd_u8; 32];
        let ind_a = Atom::from_bytes(&mut stack, &payload).as_noun();
        let ind_b = Atom::from_bytes(&mut stack, &payload).as_noun();
        assert!(!unsafe { ind_a.raw_equals(&ind_b) });

        let distinct_pair = Cell::new(&mut stack, ind_a, ind_b).as_noun();
        let shared_pair = Cell::new(&mut stack, ind_a, ind_a).as_noun();

        let jammed_distinct = jam(&mut stack, distinct_pair);
        let jammed_shared = jam(&mut stack, shared_pair);
        let space = stack.noun_space();
        assert!(
            crate::ext::noun_equality(
                jammed_distinct.as_noun().in_space(&space),
                jammed_shared.as_noun().in_space(&space),
            ),
            "pointer-distinct equal indirect atoms must produce byte-identical jam with backref"
        );

        // Shared DAG with 30 doublings (2^30 logical leaves) must jam in linear time.
        let mut dag = ind_a;
        for _ in 0..30 {
            dag = Cell::new(&mut stack, dag, dag).as_noun();
        }
        let start = std::time::Instant::now();
        let jammed_dag = jam(&mut stack, dag);
        assert!(
            start.elapsed() < std::time::Duration::from_millis(250),
            "jam on 30-level shared DAG took too long"
        );
        let cued_dag = cue(&mut stack, jammed_dag).expect("cue shared DAG");
        let space2 = stack.noun_space();
        assert!(crate::ext::noun_equality(
            dag.in_space(&space2),
            cued_dag.in_space(&space2)
        ));
    }
}
