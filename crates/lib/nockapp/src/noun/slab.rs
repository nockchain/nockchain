#![allow(clippy::missing_safety_doc)]

use std::alloc::Layout;
use std::fmt::Debug;
use std::hash::{BuildHasher, RandomState};
use std::mem::size_of;
use std::ptr::copy_nonoverlapping;

use bitvec::prelude::{BitSlice, Lsb0};
use bitvec::view::BitView;
use bytes::Bytes;
use either::Either;
use ibig::Stack;
use intmap::IntMap;
use nockvm::ext::noun_equality;
use nockvm::mem::NockStack;
use nockvm::mug::{calc_atom_mug_u32, calc_cell_mug_u32, get_mug, set_mug};
use nockvm::noun::{
    Atom, BrandedNounSpace, Cell, CellMemory, DirectAtom, IndirectAtom, Noun, NounAllocator,
    NounSpace, D, DIRECT_MAX,
};
use nockvm::serialization::{met0_u64_to_usize, met0_usize};
use thiserror::Error;

const CELL_MEM_WORD_SIZE: usize = (size_of::<CellMemory>() + 7) >> 3;

const CACHED_MUG_METADATA_MASK: u64 = 0x7fff_ffff;

// H7 frame-arena profiling (temporary): gross block bytes allocated, freed by
// frame pops, and copied to base. Print a summary via `arena_stats_dump()`.
pub static ARENA_ALLOC_BYTES: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
pub static ARENA_POP_FREED_BYTES: std::sync::atomic::AtomicU64 =
    std::sync::atomic::AtomicU64::new(0);
pub static ARENA_COPYBASE_CALLS: std::sync::atomic::AtomicU64 =
    std::sync::atomic::AtomicU64::new(0);
pub static ARENA_PRESERVE_BYTES: std::sync::atomic::AtomicU64 =
    std::sync::atomic::AtomicU64::new(0);
pub static ARENA_POP_COUNT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

pub fn arena_stats_dump(tag: &str) {
    use std::sync::atomic::Ordering::Relaxed;
    let a = ARENA_ALLOC_BYTES.load(Relaxed);
    let f = ARENA_POP_FREED_BYTES.load(Relaxed);
    let pb = ARENA_PRESERVE_BYTES.load(Relaxed);
    let cc = ARENA_COPYBASE_CALLS.load(Relaxed);
    let pc = ARENA_POP_COUNT.load(Relaxed);
    eprintln!(
        "[arena-stats {tag}] alloc={:.2}GB pop_freed={:.2}GB preserve_copied={:.2}GB \
         copy_to_base_calls={cc} pops={pc}",
        a as f64 / 1.073741824e9,
        f as f64 / 1.073741824e9,
        pb as f64 / 1.073741824e9,
    );
}

/// A single bump-allocation region: a set of size-classed backing blocks plus
/// the current bump frontier into the active block. A [`NounSlab`] is a stack
/// of these — the top region (`current`) receives all allocations, and frame
/// push/pop manipulate the stack. With no frames pushed there is exactly one
/// region and behavior is identical to a flat bump arena.
struct Region {
    slabs: Vec<(*mut u8, Layout)>,
    allocation_start: *mut u64,
    allocation_stop: *mut u64,
}

/// A self-contained arena for allocating nouns.
pub struct NounSlab<J = NockJammer> {
    root: Noun,
    /// The active region; all allocations land here.
    current: Region,
    /// Senior regions, parents of `current`. A `push_frame` moves the old
    /// `current` here; `pop_frame_preserving` copies escaping nouns down into
    /// the top of this stack and frees the old `current`.
    frames: Vec<Region>,
    _phantom: std::marker::PhantomData<J>,
}

/// A recorded bump-allocation frontier in a [`NounSlab`]. Pass to
/// [`NounSlab::rewind_to`] to free everything allocated since and reclaim the
/// memory. Only valid for the slab it was taken from.
#[derive(Clone, Copy)]
pub struct SlabCheckpoint {
    slabs_len: usize,
    allocation_start: *mut u64,
    allocation_stop: *mut u64,
}

unsafe fn raw_alloc(new_layout: Layout) -> *mut u8 {
    if new_layout.size() == 0 {
        std::alloc::handle_alloc_error(new_layout);
    }
    assert!(new_layout.align().is_power_of_two(), "Invalid alignment");
    let slab = std::alloc::alloc(new_layout);
    if slab.is_null() {
        std::alloc::handle_alloc_error(new_layout);
    } else {
        slab
    }
}

impl Region {
    fn empty() -> Self {
        Region {
            slabs: Vec::new(),
            allocation_start: std::ptr::null_mut(),
            allocation_stop: std::ptr::null_mut(),
        }
    }

    fn contains_ptr(&self, ptr: *const u8) -> bool {
        self.slabs.iter().any(|(base, layout)| unsafe {
            !base.is_null() && ptr >= *base as *const u8 && ptr < base.add(layout.size())
        })
    }

    fn ptr_ranges_into(&self, ranges: &mut Vec<(usize, usize)>) {
        for (base, layout) in &self.slabs {
            if base.is_null() || layout.size() == 0 {
                continue;
            }
            let start = *base as usize;
            let end = start + layout.size();
            ranges.push((start, end));
        }
    }

    /// Free every backing block in this region.
    fn dealloc(&mut self) {
        for (base, layout) in self.slabs.drain(..) {
            if !base.is_null() {
                unsafe { std::alloc::dealloc(base, layout) };
            }
        }
        self.allocation_start = std::ptr::null_mut();
        self.allocation_stop = std::ptr::null_mut();
    }

    #[inline]
    unsafe fn has_capacity(&self, words: usize) -> bool {
        !self.allocation_start.is_null()
            && words <= self.allocation_stop.offset_from(self.allocation_start) as usize
    }

    /// Ensure the active block has room for `words` 8-byte words, growing with a
    /// fresh geometrically-larger block if not.
    unsafe fn ensure(&mut self, words: usize) {
        if !self.has_capacity(words) {
            let next_idx = std::cmp::max(self.slabs.len(), min_idx_for_size(words));
            self.slabs
                .resize(next_idx + 1, (std::ptr::null_mut(), Layout::new::<u8>()));
            let new_size = idx_to_size(next_idx);
            let new_layout = Layout::array::<u64>(new_size).unwrap_or_else(|err| {
                panic!(
                    "Panicked with {err:?} at {}:{} (git sha: {:?})",
                    file!(),
                    line!(),
                    option_env!("GIT_SHA")
                )
            });
            let new_slab = raw_alloc(new_layout);
            let new_slab_u64 = new_slab as *mut u64;
            self.slabs[next_idx] = (new_slab, new_layout);
            self.allocation_start = new_slab_u64;
            self.allocation_stop = new_slab_u64.add(new_size);
            let prev = ARENA_ALLOC_BYTES
                .fetch_add((new_size * 8) as u64, std::sync::atomic::Ordering::Relaxed);
            // Dump on each ~2 GiB gross-alloc boundary (pops can be rare if the
            // mint is dominated by a few huge arms).
            const STEP: u64 = 2 << 30;
            if prev / STEP != (prev + (new_size * 8) as u64) / STEP
                && std::env::var_os("HONK_ARENA_STATS").is_some()
            {
                arena_stats_dump("alloc-2GB");
            }
        }
    }

    fn total_bytes(&self) -> u64 {
        self.slabs
            .iter()
            .map(|(_, layout)| layout.size() as u64)
            .sum()
    }

    unsafe fn alloc_indirect(&mut self, words: usize) -> *mut u64 {
        let raw_size = words + 2;
        self.ensure(raw_size);
        let new_indirect_ptr = self.allocation_start;
        self.allocation_start = self.allocation_start.add(raw_size);
        new_indirect_ptr
    }

    unsafe fn alloc_cell(&mut self) -> *mut CellMemory {
        self.ensure(CELL_MEM_WORD_SIZE);
        let new_cell_ptr = self.allocation_start as *mut CellMemory;
        self.allocation_start = std::ptr::with_exposed_provenance_mut(
            self.allocation_start.expose_provenance()
                + (CELL_MEM_WORD_SIZE * std::mem::size_of::<u64>()),
        );
        new_cell_ptr
    }

    unsafe fn alloc_struct<T>(&mut self, count: usize) -> *mut T {
        let layout = Layout::array::<T>(count).expect("Bad layout in alloc_struct");
        let word_size = (layout.size() + 7) >> 3;
        assert!(layout.align() <= std::mem::size_of::<u64>());
        self.ensure(word_size);
        let new_struct_ptr = self.allocation_start as *mut T;
        self.allocation_start = self.allocation_start.add(word_size);
        new_struct_ptr
    }

    unsafe fn alloc_layout(&mut self, layout: Layout) -> *mut u64 {
        let word_size = (layout.size() + 7) >> 3;
        self.ensure(word_size);
        let ptr = self.allocation_start;
        self.allocation_start = self.allocation_start.add(word_size);
        ptr
    }
}

/// Deep-copy `root` into `dest`, copying only nodes for which `is_junior`
/// returns true (the rest are shared by reference, assumed already resident in
/// `dest` or a region that outlives it). Internal sharing is preserved via a
/// pointer-keyed dedup map. Used by both `pop_frame_preserving` (junior = the
/// popped region) and `copy_to_base` (junior = anything not in the base).
unsafe fn copy_region_subset(
    dest: &mut Region,
    root: Noun,
    space: &NounSpace,
    is_junior: &dyn Fn(*const u8) -> bool,
) -> Noun {
    let mut copied: IntMap<u64, Noun> = IntMap::new();
    let mut copied_bytes: u64 = 0;
    let mut out: Noun = D(0);
    let mut copy_stack = vec![(root, std::ptr::addr_of_mut!(out))];
    while let Some((noun, dst)) = copy_stack.pop() {
        match noun.as_either_direct_allocated() {
            Either::Left(_direct) => {
                *dst = noun;
            }
            Either::Right(allocated) => match allocated.as_either() {
                Either::Left(indirect) => {
                    let indirect_ptr = indirect.as_atom().in_space(space).raw_pointer();
                    if !is_junior(indirect_ptr as *const u8) {
                        *dst = noun;
                        continue;
                    }
                    if let Some(copied_noun) = copied.get(indirect_ptr as u64) {
                        *dst = *copied_noun;
                        continue;
                    }
                    let indirect_mem_size = indirect.as_atom().in_space(space).raw_size();
                    copied_bytes += (indirect_mem_size as u64) * 8;
                    let indirect_new_mem =
                        dest.alloc_indirect(indirect.as_atom().in_space(space).size());
                    copy_nonoverlapping(indirect_ptr, indirect_new_mem, indirect_mem_size);
                    *indirect_new_mem &= CACHED_MUG_METADATA_MASK;
                    let copied_noun = IndirectAtom::from_raw_pointer(indirect_new_mem)
                        .as_atom()
                        .as_noun();
                    copied.insert(indirect_ptr as u64, copied_noun);
                    *dst = copied_noun;
                }
                Either::Right(cell) => {
                    let cell_ptr = cell.in_space(space).raw_pointer();
                    if !is_junior(cell_ptr as *const u8) {
                        *dst = noun;
                        continue;
                    }
                    if let Some(copied_noun) = copied.get(cell_ptr as u64) {
                        *dst = *copied_noun;
                        continue;
                    }
                    copied_bytes += (CELL_MEM_WORD_SIZE as u64) * 8;
                    let cell_new_mem = dest.alloc_cell();
                    copy_nonoverlapping(cell_ptr, cell_new_mem, 1);
                    (*cell_new_mem).metadata &= CACHED_MUG_METADATA_MASK;
                    let copied_noun = Cell::from_raw_pointer(cell_new_mem).as_noun();
                    copied.insert(cell_ptr as u64, copied_noun);
                    *dst = copied_noun;
                    copy_stack.push((
                        cell.in_space(space).tail().noun(),
                        std::ptr::addr_of_mut!((*cell_new_mem).tail),
                    ));
                    copy_stack.push((
                        cell.in_space(space).head().noun(),
                        std::ptr::addr_of_mut!((*cell_new_mem).head),
                    ));
                }
            },
        }
    }
    ARENA_PRESERVE_BYTES.fetch_add(copied_bytes, std::sync::atomic::Ordering::Relaxed);
    out
}

impl<J> Debug for NounSlab<J> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("NounSlab")
            .field("root", &self.root)
            .field("slabs", &self.current.slabs)
            .field("frames", &self.frames.len())
            .field("allocation_start", &self.current.allocation_start)
            .field("allocation_stop", &self.current.allocation_stop)
            .finish()
    }
}

impl<J> NounSlab<J> {
    fn contains_ptr(&self, ptr: *const u8) -> bool {
        self.current.contains_ptr(ptr) || self.frames.iter().any(|f| f.contains_ptr(ptr))
    }

    fn rehome_noun(&mut self, noun: Noun) -> Noun {
        let mut copied = IntMap::new();
        // Iterative worklist: network-decoded nouns can be arbitrarily deep
        // (a jammed right-leaning chain compresses ~60,000 cells into
        // ~45 KB), so the re-homing walk must not recurse on the worker
        // thread's stack.
        enum Task {
            Rehome(Noun),
            FinishCell {
                src: Noun,
                src_key: u64,
                cell_ptr: *const CellMemory,
                src_head: Noun,
                src_tail: Noun,
            },
        }

        let mut results: Vec<Noun> = Vec::new();
        let mut stack = vec![Task::Rehome(noun)];
        while let Some(task) = stack.pop() {
            match task {
                Task::Rehome(noun) => match noun.as_either_direct_allocated() {
                    Either::Left(direct) => results.push(direct.as_noun()),
                    Either::Right(allocated) => match allocated.as_either() {
                        Either::Left(indirect) => {
                            let Some(data_ptr) = indirect.data_pointer_stack() else {
                                panic!(
                                    "Cannot splice offset-form noun into NounSlab without a source NounSpace"
                                );
                            };
                            if self.contains_ptr(data_ptr as *const u8) {
                                results.push(noun);
                                continue;
                            }

                            let src_ptr = unsafe { indirect.to_raw_pointer_stack() };
                            let src_key = src_ptr as u64;
                            if let Some(copied_noun) = copied.get(src_key) {
                                results.push(*copied_noun);
                                continue;
                            }

                            let size = unsafe { *src_ptr.add(1) as usize };
                            let new_mem = unsafe { self.alloc_indirect(size) };
                            unsafe {
                                copy_nonoverlapping(src_ptr, new_mem, size + 2);
                            }
                            let copied_noun = unsafe {
                                IndirectAtom::from_raw_pointer(new_mem).as_atom().as_noun()
                            };
                            copied.insert(src_key, copied_noun);
                            results.push(copied_noun);
                        }
                        Either::Right(cell) => {
                            let Some(cell_ptr) = cell.stack_memory_pointer() else {
                                panic!(
                                    "Cannot splice offset-form noun into NounSlab without a source NounSpace"
                                );
                            };
                            let src_key = cell_ptr as u64;
                            if let Some(copied_noun) = copied.get(src_key) {
                                results.push(*copied_noun);
                                continue;
                            }

                            let src_head = unsafe { (*cell_ptr).head };
                            let src_tail = unsafe { (*cell_ptr).tail };
                            stack.push(Task::FinishCell {
                                src: noun,
                                src_key,
                                cell_ptr,
                                src_head,
                                src_tail,
                            });
                            // LIFO: head converts first (deeper in `results`),
                            // tail second (on top), matching the recursion order.
                            stack.push(Task::Rehome(src_tail));
                            stack.push(Task::Rehome(src_head));
                        }
                    },
                },
                Task::FinishCell {
                    src,
                    src_key,
                    cell_ptr,
                    src_head,
                    src_tail,
                } => {
                    let rehomed_tail = results.pop().expect("cell tail result is pending");
                    let rehomed_head = results.pop().expect("cell head result is pending");

                    if self.contains_ptr(cell_ptr as *const u8)
                        && unsafe { rehomed_head.raw_equals(&src_head) }
                        && unsafe { rehomed_tail.raw_equals(&src_tail) }
                    {
                        copied.insert(src_key, src);
                        results.push(src);
                    } else {
                        let copied_noun = Cell::new(self, rehomed_head, rehomed_tail).as_noun();
                        copied.insert(src_key, copied_noun);
                        results.push(copied_noun);
                    }
                }
            }
        }
        results
            .pop()
            .expect("rehome_noun produces exactly one root result")
    }

    pub fn coerce_jammer<I>(mut self) -> NounSlab<I> {
        let current = std::mem::replace(&mut self.current, Region::empty());
        let frames = std::mem::take(&mut self.frames);
        NounSlab {
            root: self.root,
            current,
            frames,
            _phantom: std::marker::PhantomData,
        }
    }

    pub fn to_vec(&self) -> Vec<Self> {
        let space = self.noun_space();
        self.root
            .in_space(&space)
            .list_iter()
            .map(|n| {
                let mut slab = Self::new();
                slab.copy_into(n.noun(), &space);
                slab
            })
            .collect()
    }

    pub fn modify<F: FnOnce(Noun) -> Vec<Noun>>(&mut self, f: F) {
        let new_root_base = f(self.root);
        let rehomed_root_base: Vec<Noun> = new_root_base
            .into_iter()
            .map(|noun| self.rehome_noun(noun))
            .collect();
        let new_root = nockvm::noun::T(self, &rehomed_root_base);
        self.set_root(new_root);
    }

    pub fn modify_noun<F: FnOnce(Noun) -> Noun>(&mut self, f: F) {
        let new_root = self.rehome_noun(f(self.root));
        self.set_root(new_root);
    }

    pub fn modify_with_imports3<F: FnOnce((Noun, Noun, Noun), Noun) -> Vec<Noun>>(
        &mut self,
        f: F,
        imports: (Noun, Noun, Noun),
        space: &NounSpace,
    ) {
        let old_root = self.root;
        let imported = (
            self.copy_into(imports.0, space),
            self.copy_into(imports.1, space),
            self.copy_into(imports.2, space),
        );
        let new_root_base = f(imported, old_root);
        let rehomed_root_base: Vec<Noun> = new_root_base
            .into_iter()
            .map(|noun| self.rehome_noun(noun))
            .collect();
        let new_root = nockvm::noun::T(self, &rehomed_root_base);
        self.set_root(new_root);
    }
}

impl<J> Clone for NounSlab<J> {
    fn clone(&self) -> Self {
        let mut slab = Self::new();
        let space = self.noun_space();
        slab.copy_into(self.root, &space);
        slab
    }
}

impl<J> NounAllocator for NounSlab<J> {
    unsafe fn alloc_indirect(&mut self, words: usize) -> *mut u64 {
        self.current.alloc_indirect(words)
    }
    unsafe fn alloc_cell(&mut self) -> *mut CellMemory {
        self.current.alloc_cell()
    }

    unsafe fn alloc_struct<T>(&mut self, count: usize) -> *mut T {
        self.current.alloc_struct(count)
    }

    unsafe fn equals(&mut self, a: *mut Noun, b: *mut Noun) -> bool {
        let a = unsafe { &mut *a };
        let b = unsafe { &mut *b };
        let space = self.noun_space();
        noun_equality((*a).in_space(&space), (*b).in_space(&space))
    }

    fn noun_space(&self) -> NounSpace {
        // In release builds, spaces with no PMA resolve pointer-form nouns as
        // identity without consulting the range list (see
        // NounSpace::resolve_stack_ptr), so don't pay to build it — this is
        // called per helper invocation in native-compiler hot paths, and the
        // per-call Vec construction dominated hoon-138 compilation. Debug
        // builds keep the ranges so resolution can validate pointers.
        #[cfg(debug_assertions)]
        {
            NounSpace::empty().with_extra_ptr_ranges(self.ptr_ranges())
        }
        #[cfg(not(debug_assertions))]
        {
            NounSpace::empty()
        }
    }
}

/// # Safety: sending a slab across threads relies on the invariant that every noun reachable from
/// its root is allocated inside the slab.
unsafe impl Send for NounSlab {}

impl<J> Default for NounSlab<J> {
    fn default() -> Self {
        Self::new()
    }
}

impl<J> NounSlab<J> {
    pub fn from_noun(noun: Noun, space: &NounSpace) -> Self {
        let mut slab = Self::new();
        slab.copy_into(noun, space);
        slab
    }
}

impl<const N: usize, J> From<[Noun; N]> for NounSlab<J> {
    fn from(nouns: [Noun; N]) -> Self {
        let mut slab = Self::new();
        let nouns = nouns.map(|noun| slab.rehome_noun(noun));
        let new_root = nockvm::noun::T(&mut slab, &nouns);
        slab.set_root(new_root);
        slab
    }
}

impl<J> NounSlab<J> {
    /// Make a new noun slab with D(0) as the root
    #[tracing::instrument]
    pub fn new() -> Self {
        let root: Noun = D(0);
        NounSlab {
            root,
            current: Region::empty(),
            frames: Vec::new(),
            _phantom: std::marker::PhantomData,
        }
    }

    /// Record the current bump-allocation frontier so a later
    /// [`Self::rewind_to`] can reclaim everything allocated after it. Growth
    /// only ever appends backing blocks at index >= `slabs.len()` and never
    /// rewrites earlier ones, so this triple fully captures the frontier.
    ///
    /// Operates on the active (top) region only; do not mix with
    /// `push_frame`/`pop_frame_preserving` across a single checkpoint/rewind
    /// pair (they manipulate the region stack independently).
    pub fn checkpoint(&self) -> SlabCheckpoint {
        SlabCheckpoint {
            slabs_len: self.current.slabs.len(),
            allocation_start: self.current.allocation_start,
            allocation_stop: self.current.allocation_stop,
        }
    }

    /// Free every backing block allocated since `checkpoint` and restore the
    /// bump frontier, reclaiming that memory (the geometrically-larger later
    /// slabs are where the bulk lives). Allocations before the checkpoint are
    /// untouched and remain valid.
    ///
    /// # Safety
    /// Every noun allocated into this slab after `checkpoint` was taken — and
    /// `root` if it points there — is invalidated, and any cached raw pointer
    /// into the reclaimed region dangles. The caller must guarantee nothing
    /// live references it.
    pub unsafe fn rewind_to(&mut self, checkpoint: SlabCheckpoint) {
        debug_assert!(
            checkpoint.slabs_len <= self.current.slabs.len(),
            "checkpoint is newer than the current slab state"
        );
        for (base, layout) in self.current.slabs.drain(checkpoint.slabs_len..) {
            if !base.is_null() {
                std::alloc::dealloc(base, layout);
            }
        }
        self.current.allocation_start = checkpoint.allocation_start;
        self.current.allocation_stop = checkpoint.allocation_stop;
    }

    /// Push a new allocation frame. Subsequent allocations land in a fresh
    /// region on top of the stack; the previous region becomes a senior parent.
    /// Pair with [`Self::pop_frame_preserving`].
    pub fn push_frame(&mut self) {
        let parent = std::mem::replace(&mut self.current, Region::empty());
        self.frames.push(parent);
    }

    /// Pop the active frame, preserving the nouns in `roots` into the parent
    /// region, then free the active region's memory.
    ///
    /// Each root is rewritten in place to an equivalent noun whose
    /// active-region-resident nodes have been copied down into the parent
    /// (preserving structure and internal sharing), while nodes already
    /// resident in a senior region are shared by reference (never duplicated) —
    /// the same junior/senior discipline as NockStack's `preserve`. After this
    /// returns, the rewritten roots are valid and the active region's scratch is
    /// reclaimed.
    ///
    /// # Safety
    /// Every noun allocated in the active region that is NOT reachable from
    /// `roots` is invalidated, and any cached raw pointer into the active region
    /// dangles. The caller must guarantee nothing live references active-region
    /// memory except through `roots`.
    pub unsafe fn pop_frame_preserving(&mut self, roots: &mut [Noun]) {
        assert!(
            !self.frames.is_empty(),
            "pop_frame_preserving called without a matching push_frame"
        );
        // Ranges across every live region (active + all seniors) for debug-build
        // pointer validation during traversal; release builds resolve by
        // identity and ignore the ranges (see `noun_space`).
        #[cfg(debug_assertions)]
        let space = NounSpace::empty().with_extra_ptr_ranges(self.ptr_ranges());
        #[cfg(not(debug_assertions))]
        let space = NounSpace::empty();
        // Make the parent the active region; `child` holds the popped region.
        // Allocations made by the preserve copy below now land in the parent.
        let parent = match self.frames.pop() {
            Some(f) => f,
            // Unreachable: the assert above guarantees frames is non-empty.
            None => unreachable!("pop_frame_preserving called without a matching push_frame"),
        };
        let child = std::mem::replace(&mut self.current, parent);
        let is_junior = |ptr: *const u8| child.contains_ptr(ptr);
        for root in roots.iter_mut() {
            *root = copy_region_subset(&mut self.current, *root, &space, &is_junior);
        }
        let mut child = child;
        {
            use std::sync::atomic::Ordering::Relaxed;
            ARENA_POP_FREED_BYTES.fetch_add(child.total_bytes(), Relaxed);
            let n = ARENA_POP_COUNT.fetch_add(1, Relaxed) + 1;
            if n.is_multiple_of(20_000) && std::env::var_os("HONK_ARENA_STATS").is_some() {
                arena_stats_dump("periodic");
            }
        }
        child.dealloc();
    }

    /// Copy `noun` into the base (outermost) region so it survives every frame
    /// pop for the lifetime of this slab. Nodes already resident in the base are
    /// shared by reference; nodes in the active frame or any intermediate frame
    /// are copied down into the base. With no frame active this is a no-op (the
    /// active region IS the base).
    ///
    /// Use for values inserted into whole-compile-lifetime stores (e.g. id
    /// interning tables, lazy-resolver caches) from inside a frame, so they do
    /// not dangle when the frame is popped.
    ///
    /// # Safety
    /// The returned noun is valid for the lifetime of the slab. The original
    /// `noun` (if frame-resident) is unaffected and still belongs to its frame.
    pub unsafe fn copy_to_base(&mut self, noun: Noun) -> Noun {
        if self.frames.is_empty() {
            // The active region is already the base.
            return noun;
        }
        ARENA_COPYBASE_CALLS.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        #[cfg(debug_assertions)]
        let space = NounSpace::empty().with_extra_ptr_ranges(self.ptr_ranges());
        #[cfg(not(debug_assertions))]
        let space = NounSpace::empty();
        // Capture the base region's ranges before copying (the copy appends to
        // it); a source pointer in this set is senior (already in base).
        let mut base_ranges: Vec<(usize, usize)> = Vec::new();
        self.frames[0].ptr_ranges_into(&mut base_ranges);
        let is_junior = |ptr: *const u8| {
            let addr = ptr as usize;
            !base_ranges.iter().any(|(s, e)| addr >= *s && addr < *e)
        };
        let mut base = std::mem::replace(&mut self.frames[0], Region::empty());
        let result = copy_region_subset(&mut base, noun, &space, &is_junior);
        self.frames[0] = base;
        result
    }

    /// Copy the root from another slab into this slab, set this slab's root to the copied root
    pub fn copy_from_slab(&mut self, other: &NounSlab) {
        let space = other.noun_space();
        self.copy_into(other.root, &space);
    }

    /// Copy a noun into this slab and set that noun as the root noun.
    pub fn copy_into(&mut self, copy_root: Noun, space: &NounSpace) -> Noun {
        let mut copied: IntMap<u64, Noun> = IntMap::new();
        // let mut copy_stack = vec![(copy_root, &mut self.root as *mut Noun)];
        let mut copy_stack = vec![(copy_root, std::ptr::addr_of_mut!(self.root))];
        while let Some((noun, dest)) = copy_stack.pop() {
            match noun.as_either_direct_allocated() {
                Either::Left(_direct) => {
                    unsafe { *dest = noun };
                }
                Either::Right(allocated) => match allocated.as_either() {
                    Either::Left(indirect) => {
                        let indirect_ptr =
                            unsafe { indirect.as_atom().in_space(space).raw_pointer() };
                        let indirect_mem_size = indirect.as_atom().in_space(space).raw_size();
                        if let Some(copied_noun) = copied.get(indirect_ptr as u64) {
                            unsafe { *dest = *copied_noun };
                            continue;
                        }
                        let indirect_new_mem = unsafe {
                            self.alloc_indirect(indirect.as_atom().in_space(space).size())
                        };
                        unsafe {
                            copy_nonoverlapping(indirect_ptr, indirect_new_mem, indirect_mem_size);
                            *indirect_new_mem &= CACHED_MUG_METADATA_MASK;
                        };
                        let copied_noun = unsafe {
                            IndirectAtom::from_raw_pointer(indirect_new_mem)
                                .as_atom()
                                .as_noun()
                        };
                        copied.insert(indirect_ptr as u64, copied_noun);
                        unsafe { *dest = copied_noun };
                    }
                    Either::Right(cell) => {
                        let cell_ptr = unsafe { cell.in_space(space).raw_pointer() };
                        if let Some(copied_noun) = copied.get(cell_ptr as u64) {
                            unsafe { *dest = *copied_noun };
                            continue;
                        }
                        let cell_new_mem = unsafe { self.alloc_cell() };
                        unsafe {
                            copy_nonoverlapping(cell_ptr, cell_new_mem, 1);
                            (*cell_new_mem).metadata &= CACHED_MUG_METADATA_MASK;
                        };
                        let copied_noun = unsafe { Cell::from_raw_pointer(cell_new_mem).as_noun() };
                        copied.insert(cell_ptr as u64, copied_noun);
                        unsafe { *dest = copied_noun };
                        unsafe {
                            // copy_stack
                            //     .push((cell.tail(), &mut (*cell_new_mem).tail as *mut Noun));
                            // copy_stack
                            //     .push((cell.head(), &mut (*cell_new_mem).head as *mut Noun));
                            copy_stack.push((
                                cell.in_space(space).tail().noun(),
                                std::ptr::addr_of_mut!((*cell_new_mem).tail),
                            ));
                            copy_stack.push((
                                cell.in_space(space).head().noun(),
                                std::ptr::addr_of_mut!((*cell_new_mem).head),
                            ));
                        }
                    }
                },
            }
        }
        self.root
    }

    /// Copy the root noun from this slab into the given NockStack.
    ///
    /// Note that this consumes the slab, the slab will be freed after and the root noun returned
    /// referencing the stack. Nouns referencing the slab should not be used past this point.
    #[tracing::instrument(skip(self, stack), level = "trace")]
    pub fn copy_to_stack(self, stack: &mut NockStack) -> Noun {
        let space = stack.noun_space().with_extra_ptr_ranges(self.ptr_ranges());
        let mut res = D(0);
        let mut copy_stack = vec![(self.root, &mut res as *mut Noun)];
        while let Some((noun, dest)) = copy_stack.pop() {
            if let Ok(allocated) = noun.as_allocated() {
                let noun_handle = noun.in_space(&space);
                if let Some(forward) = unsafe { noun_handle.forwarding_pointer() } {
                    unsafe { *dest = forward.noun() };
                } else {
                    match allocated.as_either() {
                        Either::Left(indirect) => {
                            let raw_pointer =
                                unsafe { indirect.as_atom().in_space(&space).raw_pointer() };
                            let raw_size = indirect.as_atom().in_space(&space).raw_size();
                            unsafe {
                                let indirect_mem = stack
                                    .alloc_indirect(indirect.as_atom().in_space(&space).size());
                                std::ptr::copy_nonoverlapping(raw_pointer, indirect_mem, raw_size);
                                indirect
                                    .as_atom()
                                    .in_space(&space)
                                    .set_forwarding_pointer(indirect_mem);
                                *dest = IndirectAtom::from_raw_pointer(indirect_mem)
                                    .as_atom()
                                    .as_noun();
                            }
                        }
                        Either::Right(cell) => {
                            let raw_pointer = unsafe { cell.in_space(&space).raw_pointer() };
                            unsafe {
                                let cell_mem = stack.alloc_cell();
                                copy_nonoverlapping(raw_pointer, cell_mem, 1);
                                copy_stack.push((
                                    cell.in_space(&space).tail().noun(),
                                    &mut (*cell_mem).tail as *mut Noun,
                                ));
                                copy_stack.push((
                                    cell.in_space(&space).head().noun(),
                                    &mut (*cell_mem).head as *mut Noun,
                                ));
                                cell.in_space(&space).set_forwarding_pointer(cell_mem);
                                *dest = Cell::from_raw_pointer(cell_mem).as_noun()
                            }
                        }
                    }
                }
            } else {
                unsafe {
                    *dest = noun;
                } // Direct atom
            }
        }
        res
    }

    pub fn noun_space_with_stack(&self, stack: &NockStack) -> NounSpace {
        stack.noun_space().with_extra_ptr_ranges(self.ptr_ranges())
    }

    /// Run `f` with this slab's noun space branded by a fresh generative
    /// brand. Branded handles obtained from `bspace` (via `bspace.handle(..)`)
    /// resolve this slab's nouns, but cannot be combined with branded handles
    /// from any other space and cannot escape `f` — the provenance check is a
    /// compile error, not a runtime range test. This is the slab-side entry to
    /// `NounSpace::with_brand`; the generative `'id` requires the closure form
    /// (a branded space cannot be returned).
    pub fn with_brand<R>(&self, f: impl for<'id> FnOnce(BrandedNounSpace<'_, 'id>) -> R) -> R {
        let space = NounAllocator::noun_space(self);
        space.with_brand(f)
    }

    /// Bytes reserved by this slab's backing allocation regions.
    pub fn allocated_bytes(&self) -> u64 {
        self.frames
            .iter()
            .fold(self.current.total_bytes(), |total, frame| {
                total.saturating_add(frame.total_bytes())
            })
    }

    pub fn ptr_ranges(&self) -> Vec<(usize, usize)> {
        let mut ranges = Vec::with_capacity(self.current.slabs.len());
        self.current.ptr_ranges_into(&mut ranges);
        for frame in &self.frames {
            frame.ptr_ranges_into(&mut ranges);
        }
        ranges
    }

    /// Set the root of the noun slab.
    ///
    /// Panics if the given root is not in the noun slab.
    pub fn set_root(&mut self, root: Noun) {
        if let Ok(allocated) = root.as_allocated() {
            match allocated.as_either() {
                Either::Left(indirect) => {
                    let Some(ptr) = indirect.data_pointer_stack() else {
                        panic!("Set root of NounSlab to noun from outside slab");
                    };
                    let u8_ptr = ptr as *const u8;
                    if self.contains_ptr(u8_ptr) {
                        self.root = root;
                        return;
                    }
                    panic!("Set root of NounSlab to noun from outside slab");
                }
                Either::Right(cell) => {
                    let Some(ptr) = cell.stack_memory_pointer() else {
                        panic!("Set root of NounSlab to noun from outside slab");
                    };
                    let u8_ptr = ptr as *const u8;
                    if self.contains_ptr(u8_ptr) {
                        self.root = root;
                        return;
                    }
                    panic!("Set root of NounSlab to noun from outside slab");
                }
            }
        }
        self.root = root;
    }

    /// Get the root noun
    ///
    /// # Safety
    ///
    /// The noun must not be used past the lifetime of the slab.
    pub unsafe fn root(&self) -> &Noun {
        &self.root
    }

    /// Get the root noun
    ///
    /// # Safety
    ///
    /// The noun must not be used past the lifetime of the slab.
    pub unsafe fn root_mut(&mut self) -> &mut Noun {
        &mut self.root
    }
}

impl<J: Jammer> NounSlab<J> {
    pub fn jam(&self) -> Bytes {
        let space = self.noun_space();
        J::jam(unsafe { *self.root() }, &space)
    }

    pub fn cue_into(&mut self, jammed: Bytes) -> Result<Noun, CueError> {
        J::cue(self, jammed)
    }
}

impl NounSlab<NockJammer> {
    /// Decode a jammed noun while bounding the number of encoded noun
    /// positions the decoder will process.
    pub fn cue_into_with_max_nodes(
        &mut self,
        jammed: Bytes,
        max_nodes: usize,
    ) -> Result<Noun, CueError> {
        self.cue_into_with_limits(jammed, max_nodes, usize::MAX)
    }

    /// Decode a jammed noun, bounding encoded positions and logical depth.
    /// The root has depth zero, and referenced subtrees count toward depth.
    pub fn cue_into_with_limits(
        &mut self,
        jammed: Bytes,
        max_nodes: usize,
        max_depth: usize,
    ) -> Result<Noun, CueError> {
        let mut remaining_nodes = max_nodes;
        self.cue_into_with_node_budget(&jammed, &mut remaining_nodes, max_depth)
    }

    /// Decode from borrowed bytes and debit one node per encoded position
    /// visited, including on failure. A budget can be shared among payloads.
    pub fn cue_into_with_node_budget(
        &mut self,
        jammed: &[u8],
        remaining_nodes: &mut usize,
        max_depth: usize,
    ) -> Result<Noun, CueError> {
        NockJammer::cue_with_node_budget(self, jammed, remaining_nodes, max_depth, usize::MAX)
    }

    /// Decode from borrowed bytes while bounding encoded positions, logical
    /// depth, and expanded logical nodes across shared back-references.
    pub fn cue_into_with_node_and_logical_budget(
        &mut self,
        jammed: &[u8],
        remaining_nodes: &mut usize,
        max_depth: usize,
        max_logical_nodes: usize,
    ) -> Result<Noun, CueError> {
        NockJammer::cue_with_node_budget(
            self, jammed, remaining_nodes, max_depth, max_logical_nodes,
        )
    }
}

impl<J> Stack for NounSlab<J> {
    unsafe fn alloc_layout(&mut self, layout: Layout) -> *mut u64 {
        self.current.alloc_layout(layout)
    }
}

impl<J> Drop for NounSlab<J> {
    fn drop(&mut self) {
        self.current.dealloc();
        for frame in &mut self.frames {
            frame.dealloc();
        }
    }
}

#[derive(Debug, Error)]
pub enum CueError {
    #[error("cue: Bad backref")]
    BadBackref,
    #[error("cue: backref too big")]
    BackrefTooBig,
    #[error("cue: truncated buffer")]
    TruncatedBuffer,
    #[error("cue: decoded noun exceeds node limit {max_nodes}")]
    NodeLimitExceeded { max_nodes: usize },
    #[error("cue: decoded noun exceeds depth limit {max_depth}")]
    DepthLimitExceeded { max_depth: usize },
    #[error("cue: decoded noun exceeds logical node limit {max_logical_nodes}")]
    LogicalNodeLimitExceeded { max_logical_nodes: usize },
}

/// Slab size from vector index, in 8-byte words
fn idx_to_size(idx: usize) -> usize {
    1 << (2 * idx + 9)
}

/// Inverse of idx_to_size
fn min_idx_for_size(sz: usize) -> usize {
    let mut log2sz = sz.ilog2() as usize;
    let round_sz = 1 << log2sz;
    if round_sz != sz {
        log2sz += 1;
    };
    if log2sz <= 9 {
        0
    } else {
        (log2sz - 9).div_ceil(2)
    }
}

pub struct NounMap<V>(IntMap<u64, Vec<(Noun, V)>>);

impl<V> Default for NounMap<V> {
    fn default() -> Self {
        Self::new()
    }
}

impl<V> NounMap<V> {
    pub fn new() -> Self {
        NounMap(IntMap::new())
    }
    pub fn insert(&mut self, key: Noun, value: V, space: &NounSpace) {
        let key_mug = slab_mug(key, space) as u64;
        if let Some(vec) = self.0.get_mut(key_mug) {
            let mut chain_iter = vec[..].iter_mut();
            if let Some(entry) =
                chain_iter.find(|entry| noun_equality(key.in_space(space), entry.0.in_space(space)))
            {
                entry.1 = value;
            } else {
                vec.push((key, value))
            }
        } else {
            self.0.insert(key_mug, vec![(key, value)]);
        }
    }

    pub fn get(&self, key: Noun, space: &NounSpace) -> Option<&V> {
        let key_mug = slab_mug(key, space) as u64;
        if let Some(vec) = self.0.get(key_mug) {
            let mut chain_iter = vec[..].iter();
            if let Some(entry) = chain_iter
                .find(|entry| noun_equality((key as Noun).in_space(space), entry.0.in_space(space)))
            {
                Some(&entry.1)
            } else {
                None
            }
        } else {
            None
        }
    }
}

pub fn slab_equality<J, K>(a: &NounSlab<J>, b: &NounSlab<K>) -> bool {
    let mut ranges = a.ptr_ranges();
    ranges.extend(b.ptr_ranges());
    let space = NounSpace::empty().with_extra_ptr_ranges(ranges);
    noun_equality(a.root.in_space(&space), b.root.in_space(&space))
}

fn slab_mug(a: Noun, space: &NounSpace) -> u32 {
    let mut stack = vec![a];
    while let Some(noun) = stack.pop() {
        if let Ok(mut allocated) = noun.as_allocated() {
            if get_mug(noun, space).is_none() {
                match allocated.as_either() {
                    Either::Left(indirect) => unsafe {
                        set_mug(
                            &mut allocated,
                            calc_atom_mug_u32(indirect.as_atom(), space),
                            space,
                        );
                    },
                    Either::Right(cell) => match (
                        get_mug(cell.in_space(space).head().noun(), space),
                        get_mug(cell.in_space(space).tail().noun(), space),
                    ) {
                        (Some(head_mug), Some(tail_mug)) => unsafe {
                            set_mug(
                                &mut allocated,
                                calc_cell_mug_u32(head_mug, tail_mug, space),
                                space,
                            );
                        },
                        _ => {
                            stack.push(noun);
                            stack.push(cell.in_space(space).tail().noun());
                            stack.push(cell.in_space(space).head().noun());
                        }
                    },
                }
            }
        }
    }
    get_mug(a, space).expect("Noun should have a mug once mugged.")
}

enum CueStackEntry {
    DestinationPointer(*mut Noun),
    FinishCell(u64, Noun),
}

// gonna use this like an ML module
/// This makes us modular over different implementations of jam and cue
pub trait Jammer: Sized {
    fn jam(noun: Noun, space: &NounSpace) -> Bytes;
    fn cue(slab: &mut NounSlab<Self>, bytes: Bytes) -> Result<Noun, CueError>;
}

pub struct NockJammer;

impl Jammer for NockJammer {
    fn jam(noun: Noun, space: &NounSpace) -> Bytes {
        use bitvec::field::BitField;
        // LSB-first bit stream accumulated a u64 word at a time. Byte i, bit
        // i%8 of the output is stream bit i — the exact layout
        // `BitVec<u8, Lsb0>::as_raw_slice` produced — but appending costs a
        // shift-or instead of per-field `BitVec` bookkeeping.
        struct BitWriter {
            words: Vec<u64>,
            acc: u64,
            used: u32,
        }

        impl BitWriter {
            fn new() -> Self {
                Self {
                    words: Vec::with_capacity(1 << 16),
                    acc: 0,
                    used: 0,
                }
            }

            fn len(&self) -> usize {
                self.words.len() * 64 + self.used as usize
            }

            /// Append the low `count` bits of `value`, LSB first.
            #[inline]
            fn push_bits(&mut self, value: u64, count: u32) {
                debug_assert!(count <= 64);
                if count == 0 {
                    return;
                }
                let value = if count == 64 {
                    value
                } else {
                    value & ((1u64 << count) - 1)
                };
                self.acc |= value << self.used;
                let filled = self.used + count;
                if filled >= 64 {
                    self.words.push(self.acc);
                    let consumed = 64 - self.used;
                    self.acc = if consumed == 64 { 0 } else { value >> consumed };
                    self.used = filled - 64;
                } else {
                    self.used = filled;
                }
            }

            #[inline]
            fn push_zeros(&mut self, mut count: usize) {
                while count > 0 {
                    let chunk = count.min(64) as u32;
                    self.push_bits(0, chunk);
                    count -= chunk as usize;
                }
            }

            fn into_bytes(self) -> Vec<u8> {
                let bits = self.len();
                let mut out = Vec::with_capacity(bits.div_ceil(8));
                for word in &self.words {
                    out.extend_from_slice(&word.to_le_bytes());
                }
                if self.used > 0 {
                    let tail_bytes = (self.used as usize).div_ceil(8);
                    out.extend_from_slice(&self.acc.to_le_bytes()[..tail_bytes]);
                }
                out
            }
        }

        // Open-addressed structural memo keyed by 128-bit structural hash
        // (eliminating 31-bit mug rho-cycle collisions on deep head-nested
        // spines while keeping the exact same dedup relation and output bytes).
        struct JamMemo {
            entries: Vec<(u128, Noun, u64)>,
            empty: Vec<bool>,
            slot_hasher: RandomState,
            mask: usize,
            len: usize,
        }

        impl JamMemo {
            fn new() -> Self {
                let cap = 1 << 16;
                Self {
                    entries: vec![(0, D(0), 0); cap],
                    empty: vec![true; cap],
                    slot_hasher: RandomState::new(),
                    mask: cap - 1,
                    len: 0,
                }
            }

            #[inline]
            fn slot_of(&self, hash: u128) -> usize {
                self.slot_hasher.hash_one(hash) as usize & self.mask
            }

            fn grow(&mut self) {
                let cap = self.entries.len() * 2;
                let old = std::mem::replace(&mut self.entries, vec![(0, D(0), 0); cap]);
                let old_empty = std::mem::replace(&mut self.empty, vec![true; cap]);
                self.mask = cap - 1;
                for (index, entry) in old.into_iter().enumerate() {
                    if old_empty[index] {
                        continue;
                    }
                    let mut slot = self.slot_of(entry.0);
                    while !self.empty[slot] {
                        slot = (slot + 1) & self.mask;
                    }
                    self.entries[slot] = entry;
                    self.empty[slot] = false;
                }
            }

            /// Offset of an equal noun, or the slot to insert it at.
            fn find(
                &mut self,
                noun: Noun,
                hash: u128,
                space: &NounSpace,
            ) -> std::result::Result<u64, usize> {
                if (self.len + 1) * 4 >= self.entries.len() * 3 {
                    self.grow();
                }
                let mut slot = self.slot_of(hash);
                loop {
                    if self.empty[slot] {
                        return Err(slot);
                    }
                    let (entry_hash, entry_noun, offset) = self.entries[slot];
                    if entry_hash == hash
                        && (unsafe { noun.raw_equals(&entry_noun) }
                            || noun_equality(noun.in_space(space), entry_noun.in_space(space)))
                    {
                        return Ok(offset);
                    }
                    slot = (slot + 1) & self.mask;
                }
            }

            #[inline]
            fn insert_at(&mut self, slot: usize, noun: Noun, hash: u128, offset: u64) {
                self.entries[slot] = (hash, noun, offset);
                self.empty[slot] = false;
                self.len += 1;
            }
        }

        fn mat_backref(buffer: &mut BitWriter, backref: usize) {
            if backref == 0 {
                buffer.push_bits(0b111, 3);
                return;
            }
            let backref_sz = met0_u64_to_usize(backref as u64);
            let backref_sz_sz = met0_u64_to_usize(backref_sz as u64);
            buffer.push_bits(0b11, 2); // backref tag
            buffer.push_zeros(backref_sz_sz);
            buffer.push_bits(1, 1);
            buffer.push_bits(backref_sz as u64, (backref_sz_sz - 1) as u32);
            buffer.push_bits(backref as u64, backref_sz as u32);
        }

        fn mat_atom(buffer: &mut BitWriter, atom: Atom, space: &NounSpace) {
            if unsafe { atom.as_noun().raw_equals(&D(0)) } {
                buffer.push_bits(0b10, 2);
                return;
            }
            let atom_sz = met0_usize(atom, space);
            let atom_sz_sz = met0_u64_to_usize(atom_sz as u64);
            buffer.push_bits(0, 1); // atom tag
            buffer.push_zeros(atom_sz_sz);
            buffer.push_bits(1, 1);
            buffer.push_bits(atom_sz as u64, (atom_sz_sz - 1) as u32);
            if let Ok(direct) = atom.as_direct() {
                buffer.push_bits(direct.data(), atom_sz as u32);
            } else {
                for chunk in atom.in_space(space).as_bitslice()[0..atom_sz].chunks(64) {
                    buffer.push_bits(chunk.load_le::<u64>(), chunk.len() as u32);
                }
            }
        }

        let hashes = nockvm::serialization::compute_structural_hashes_128(noun, space);
        let mut backref_map = JamMemo::new();
        let mut stack = vec![noun];
        let mut buffer = BitWriter::new();
        while let Some(noun) = stack.pop() {
            let hash = nockvm::serialization::lookup_structural_hash_128(noun, space, &hashes);
            match backref_map.find(noun, hash, space) {
                Ok(backref) => {
                    if let Ok(atom) = noun.as_atom() {
                        if met0_u64_to_usize(backref) < met0_usize(atom, space) {
                            mat_backref(&mut buffer, backref as usize);
                        } else {
                            mat_atom(&mut buffer, atom, space)
                        }
                    } else {
                        mat_backref(&mut buffer, backref as usize);
                    }
                }
                Err(slot) => {
                    backref_map.insert_at(slot, noun, hash, buffer.len() as u64);
                    match noun.as_either_atom_cell() {
                        Either::Left(atom) => {
                            mat_atom(&mut buffer, atom, space);
                        }
                        Either::Right(cell) => {
                            buffer.push_bits(0b01, 2); // cell tag
                            let cell = cell.in_space(space);
                            stack.push(cell.tail().noun());
                            stack.push(cell.head().noun());
                        }
                    }
                }
            }
        }

        Bytes::from(buffer.into_bytes())
    }

    fn cue(slab: &mut NounSlab, jammed: Bytes) -> Result<Noun, CueError> {
        slab.cue_into_with_max_nodes(jammed, usize::MAX)
    }
}

impl NockJammer {
    fn cue_with_node_budget(
        slab: &mut NounSlab,
        jammed: &[u8],
        remaining_nodes: &mut usize,
        max_depth: usize,
        max_logical_nodes: usize,
    ) -> Result<Noun, CueError> {
        use bitvec::field::BitField;

        fn take_bits<'a>(
            cursor: &mut usize,
            len: usize,
            buffer: &'a BitSlice<u8, Lsb0>,
        ) -> Result<&'a BitSlice<u8, Lsb0>, CueError> {
            let end = cursor
                .checked_add(len)
                .filter(|end| *end <= buffer.len())
                .ok_or(CueError::TruncatedBuffer)?;
            let bits = &buffer[*cursor..end];
            *cursor = end;
            Ok(bits)
        }

        fn rub_backref(cursor: &mut usize, buffer: &BitSlice<u8, Lsb0>) -> Result<usize, CueError> {
            if let Some(idx) = buffer[*cursor..].first_one() {
                if idx == 0 {
                    take_bits(cursor, 1, buffer)?;
                    Ok(0)
                } else {
                    if idx > usize::BITS as usize {
                        return Err(CueError::BackrefTooBig);
                    }
                    take_bits(cursor, idx + 1, buffer)?;
                    let mut sz = 0usize;
                    let sz_slice = BitSlice::<_, Lsb0>::from_element_mut(&mut sz);
                    let size_bits = take_bits(cursor, idx - 1, buffer)?;
                    sz_slice[0..idx - 1].clone_from_bitslice(size_bits);
                    sz_slice.set(idx - 1, true);
                    if sz > usize::BITS as usize {
                        return Err(CueError::BackrefTooBig);
                    }
                    Ok(take_bits(cursor, sz, buffer)?.load_le::<usize>())
                }
            } else {
                Err(CueError::TruncatedBuffer)
            }
        }

        fn rub_atom(
            slab: &mut NounSlab,
            cursor: &mut usize,
            buffer: &BitSlice<u8, Lsb0>,
        ) -> Result<Atom, CueError> {
            if let Some(idx) = buffer[*cursor..].first_one() {
                if idx == 0 {
                    take_bits(cursor, 1, buffer)?;
                    unsafe { Ok(DirectAtom::new_unchecked(0).as_atom()) }
                } else {
                    if idx > usize::BITS as usize {
                        return Err(CueError::BackrefTooBig);
                    }
                    take_bits(cursor, idx + 1, buffer)?;
                    let mut sz = 0usize;
                    let sz_slice = BitSlice::<_, Lsb0>::from_element_mut(&mut sz);
                    let size_bits = take_bits(cursor, idx - 1, buffer)?;
                    sz_slice[0..idx - 1].clone_from_bitslice(size_bits);
                    sz_slice.set(idx - 1, true);
                    let atom_bits = take_bits(cursor, sz, buffer)?;
                    if sz < 64 {
                        let data = atom_bits.load_le::<u64>();
                        Ok(unsafe { DirectAtom::new_unchecked(data).as_atom() })
                    } else {
                        // Indirect atom
                        let indirect_words = sz.div_ceil(64);
                        let (indirect, data_ptr) =
                            unsafe { IndirectAtom::new_raw_mut_zeroed(slab, indirect_words) };
                        let words =
                            unsafe { std::slice::from_raw_parts_mut(data_ptr, indirect_words) };
                        // Jam is LSB-first. Load each unaligned word directly, including
                        // a zero-extended final fragment, rather than copying bit by bit.
                        for (word, bits) in words.iter_mut().zip(atom_bits.chunks(64)) {
                            *word = bits.load_le::<u64>();
                        }
                        let mut used_words = words.len();
                        while used_words > 1 && words[used_words - 1] == 0 {
                            used_words -= 1;
                        }
                        if used_words == 0 {
                            return Ok(unsafe { DirectAtom::new_unchecked(0).as_atom() });
                        }
                        if used_words == 1 {
                            let value = words[0];
                            if value <= DIRECT_MAX {
                                return Ok(unsafe { DirectAtom::new_unchecked(value).as_atom() });
                            }
                        }
                        unsafe {
                            let meta_ptr = words.as_mut_ptr().sub(2);
                            *meta_ptr.add(1) = used_words as u64;
                        }
                        Ok(indirect.as_atom())
                    }
                }
            } else {
                Err(CueError::TruncatedBuffer)
            }
        }

        let max_nodes = *remaining_nodes;
        if max_nodes == 0 {
            return Err(CueError::NodeLimitExceeded { max_nodes });
        }
        let mut backref_map: IntMap<u64, (Noun, usize, usize)> = IntMap::new();
        let bitslice = jammed.view_bits::<Lsb0>();
        let mut cursor = 0usize;
        let mut res = D(0);
        let mut stack = vec![CueStackEntry::DestinationPointer(&mut res)];
        let track_depth = max_depth != usize::MAX;
        let track_logical_nodes = max_logical_nodes != usize::MAX;
        let mut depth = 0;
        let mut heights = Vec::new();
        let mut logical_nodes_total = 0usize;
        let mut subtree_nodes = Vec::new();
        loop {
            match stack.pop() {
                Some(CueStackEntry::DestinationPointer(dest)) => {
                    if *remaining_nodes == 0 {
                        return Err(CueError::NodeLimitExceeded { max_nodes });
                    }
                    *remaining_nodes -= 1;
                    let backref = cursor as u64;
                    if cursor >= bitslice.len() {
                        return Err(CueError::TruncatedBuffer);
                    }
                    if bitslice[cursor] {
                        // 1
                        cursor += 1;
                        if cursor >= bitslice.len() {
                            return Err(CueError::TruncatedBuffer);
                        }
                        if bitslice[cursor] {
                            // 1 - backref
                            cursor += 1;
                            let backref = rub_backref(&mut cursor, bitslice)?;
                            let &(noun, height, sub_nodes) = backref_map
                                .get(backref as u64)
                                .ok_or(CueError::BadBackref)?;
                            if track_depth {
                                if height > max_depth - depth {
                                    return Err(CueError::DepthLimitExceeded { max_depth });
                                }
                                heights.push(height);
                            }
                            if track_logical_nodes {
                                logical_nodes_total = logical_nodes_total.saturating_add(sub_nodes);
                                if logical_nodes_total > max_logical_nodes {
                                    return Err(CueError::LogicalNodeLimitExceeded {
                                        max_logical_nodes,
                                    });
                                }
                                subtree_nodes.push(sub_nodes);
                            }
                            unsafe { *dest = noun };
                        } else {
                            // 0 - cell
                            cursor += 1;
                            if track_depth {
                                if depth == max_depth {
                                    return Err(CueError::DepthLimitExceeded { max_depth });
                                }
                                depth += 1;
                            }
                            if track_logical_nodes {
                                logical_nodes_total = logical_nodes_total.saturating_add(1);
                                if logical_nodes_total > max_logical_nodes {
                                    return Err(CueError::LogicalNodeLimitExceeded {
                                        max_logical_nodes,
                                    });
                                }
                            }
                            let (cell, cell_mem) = unsafe { Cell::new_raw_mut(slab) };
                            let noun = cell.as_noun();
                            unsafe {
                                *dest = noun;
                                stack.push(CueStackEntry::FinishCell(backref, noun));
                                stack
                                    .push(CueStackEntry::DestinationPointer(&mut (*cell_mem).tail));
                                stack
                                    .push(CueStackEntry::DestinationPointer(&mut (*cell_mem).head));
                            }
                        }
                    } else {
                        // 0 - atom
                        cursor += 1;
                        if track_logical_nodes {
                            logical_nodes_total = logical_nodes_total.saturating_add(1);
                            if logical_nodes_total > max_logical_nodes {
                                return Err(CueError::LogicalNodeLimitExceeded {
                                    max_logical_nodes,
                                });
                            }
                            subtree_nodes.push(1);
                        }
                        unsafe { *dest = rub_atom(slab, &mut cursor, bitslice)?.as_noun() };
                        backref_map.insert(backref, (unsafe { *dest }, 0, 1));
                        if track_depth {
                            heights.push(0);
                        }
                    }
                }
                Some(CueStackEntry::FinishCell(backref, noun)) => {
                    let height = if track_depth {
                        // The two children have completed in post-order.
                        let tail = heights.pop().expect("decoded cell tail");
                        let head = heights.pop().expect("decoded cell head");
                        let height = 1 + head.max(tail);
                        heights.push(height);
                        depth -= 1;
                        height
                    } else {
                        0
                    };
                    let nodes = if track_logical_nodes {
                        let tail = subtree_nodes.pop().expect("decoded cell tail nodes");
                        let head = subtree_nodes.pop().expect("decoded cell head nodes");
                        let nodes = 1usize.saturating_add(head).saturating_add(tail);
                        subtree_nodes.push(nodes);
                        nodes
                    } else {
                        1
                    };
                    backref_map.insert(backref, (noun, height, nodes));
                }
                None => {
                    break;
                }
            }
        }
        tracing::trace!("cue_into: noun_counter {}", max_nodes - *remaining_nodes);
        slab.set_root(res);
        Ok(res)
    }
}

#[cfg(test)]
mod tests {
    use std::panic::{catch_unwind, AssertUnwindSafe};

    use bitvec::prelude::*;
    use ibig::ubig;
    use nockvm::mem::{NockStack, NOCK_STACK_SIZE_TINY};
    use nockvm::noun::{AllocLocation, NounRepr, D, T};
    use nockvm::pma::{Pma, PmaCopy};
    use nockvm_macros::tas;
    use tempfile::TempDir;

    use super::*;
    use crate::AtomExt;

    #[test]
    fn region_capacity_boundaries() {
        let mut backing = [0u64; 8];
        let base = backing.as_mut_ptr();
        // This region borrows the backing slice and owns no blocks to free.
        let mut region = Region {
            slabs: Vec::new(),
            allocation_start: unsafe { base.add(3) },
            allocation_stop: unsafe { base.add(backing.len()) },
        };
        unsafe {
            assert!(region.has_capacity(0));
            assert!(region.has_capacity(4));
            assert!(region.has_capacity(5));
            assert!(!region.has_capacity(6));
            assert!(!region.has_capacity(usize::MAX));

            region.allocation_start = region.allocation_stop;
            assert!(region.has_capacity(0));
            assert!(!region.has_capacity(1));

            let empty = Region::empty();
            assert!(!empty.has_capacity(0));
            assert!(!empty.has_capacity(1));
            assert!(!empty.has_capacity(usize::MAX));
        }
    }

    fn assert_set_root_rejects(root: Noun) {
        let mut slab: NounSlab = NounSlab::new();
        let res = catch_unwind(AssertUnwindSafe(|| slab.set_root(root)));
        assert!(
            res.is_err(),
            "set_root should reject roots outside the slab"
        );
    }
    #[test]
    #[cfg_attr(miri, ignore = "memfd_create unsupported in Miri")]
    fn test_ubig_alloc() {
        let mut slab: NounSlab = NounSlab::new();
        let big_exp = ubig!(0xFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFF);
        let atom = Atom::from_ubig(&mut slab, &big_exp);
        let space = slab.noun_space();
        let big = atom.in_space(&space).as_ubig(&mut slab);
        assert_eq!(big, big_exp);
    }

    #[test]
    #[cfg_attr(miri, ignore = "memfd_create unsupported in Miri")]
    fn checkpoint_rewind_reclaims_and_preserves_prior_nouns() {
        let mut slab: NounSlab = NounSlab::new();
        // A noun allocated before the checkpoint must survive the rewind.
        let kept = T(&mut slab, &[D(5), D(23)]);
        let cp = slab.checkpoint();
        let len_at_cp = slab.current.slabs.len();
        // Allocate enough after the checkpoint to force new backing blocks.
        for i in 0..200_000u64 {
            let _ = T(&mut slab, &[D(i), D(i.wrapping_add(1))]);
        }
        assert!(
            slab.current.slabs.len() > len_at_cp,
            "test should have forced slab growth"
        );
        unsafe { slab.rewind_to(cp) };
        assert_eq!(
            slab.current.slabs.len(),
            len_at_cp,
            "rewind should free every block allocated since the checkpoint"
        );
        // Allocation resumes (reusing the reclaimed frontier).
        let fresh = T(&mut slab, &[D(7), D(8)]);
        let space = slab.noun_space();
        let kept_cell = kept.in_space(&space).as_cell().expect("kept is a cell");
        assert_eq!(kept_cell.head().as_atom().unwrap().as_u64().unwrap(), 5);
        assert_eq!(kept_cell.tail().as_atom().unwrap().as_u64().unwrap(), 23);
        let fresh_cell = fresh.in_space(&space).as_cell().expect("fresh is a cell");
        assert_eq!(fresh_cell.head().as_atom().unwrap().as_u64().unwrap(), 7);
        assert_eq!(fresh_cell.tail().as_atom().unwrap().as_u64().unwrap(), 8);
    }

    #[test]
    #[cfg_attr(miri, ignore = "memfd_create unsupported in Miri")]
    fn pop_frame_preserves_result_and_reclaims_scratch() {
        let mut slab: NounSlab = NounSlab::new();
        // Build a shared structure in the parent (keep) region.
        let shared = T(&mut slab, &[D(100), D(200)]);
        let keep_ranges_before = slab.ptr_ranges();

        // Enter a frame; everything allocated here is junior scratch.
        slab.push_frame();
        let scratch_blocks_at_push = slab.current.slabs.len();
        // A result that references the senior `shared` plus fresh junior nodes.
        let junior = T(&mut slab, &[D(7), shared]);
        let mut result = T(&mut slab, &[junior, D(9), shared]);
        // Allocate a lot of pure scratch that nothing will reference.
        for i in 0..200_000u64 {
            let _ = T(&mut slab, &[D(i), D(i.wrapping_add(1))]);
        }
        assert!(
            slab.current.slabs.len() > scratch_blocks_at_push,
            "frame should have forced scratch growth"
        );

        // Pop, preserving `result` down into the parent region.
        let mut roots = [result];
        unsafe { slab.pop_frame_preserving(&mut roots) };
        result = roots[0];
        assert!(slab.frames.is_empty(), "frame stack should be empty again");

        // The preserved result is fully valid and structurally correct.
        let space = slab.noun_space();
        let rc = result.in_space(&space).as_cell().expect("result is a cell");
        let j = rc.head().as_cell().expect("junior is a cell");
        assert_eq!(j.head().as_atom().unwrap().as_u64().unwrap(), 7);
        let rest = rc.tail().as_cell().expect("rest is a cell");
        assert_eq!(rest.head().as_atom().unwrap().as_u64().unwrap(), 9);

        // The senior `shared` was NOT duplicated: the two references to it
        // inside the preserved result are pointer-identical to each other and
        // to the original senior noun.
        let shared_in_junior = j.tail().noun();
        let shared_in_rest = rest.tail().noun();
        assert!(
            unsafe { shared_in_junior.raw_equals(&shared) },
            "senior noun reached via junior should be shared, not copied"
        );
        assert!(
            unsafe { shared_in_rest.raw_equals(&shared) },
            "senior noun reached via rest should be shared, not copied"
        );
        // The senior noun's address lies within the keep ranges captured before
        // the frame was pushed (it was never relocated).
        let shared_ptr = match shared.as_allocated().unwrap().as_either() {
            Either::Right(cell) => cell.stack_memory_pointer().unwrap() as usize,
            Either::Left(_) => unreachable!("shared is a cell"),
        };
        assert!(
            keep_ranges_before
                .iter()
                .any(|(s, e)| shared_ptr >= *s && shared_ptr < *e),
            "shared noun should still live in the original keep region"
        );
        // Values via the shared noun resolve correctly post-pop.
        let sc = shared_in_junior
            .in_space(&space)
            .as_cell()
            .expect("shared is a cell");
        assert_eq!(sc.head().as_atom().unwrap().as_u64().unwrap(), 100);
        assert_eq!(sc.tail().as_atom().unwrap().as_u64().unwrap(), 200);
    }

    #[test]
    #[cfg_attr(miri, ignore = "memfd_create unsupported in Miri")]
    fn copy_to_base_survives_frame_pop() {
        // Mirrors a whole-compile-lifetime store interning a noun built inside a
        // per-arm frame: copy_to_base relocates it to the base so it stays valid
        // after the frame is popped without the noun being among the pop roots.
        let mut slab: NounSlab = NounSlab::new();
        let base_anchor = T(&mut slab, &[D(1), D(2)]);

        slab.push_frame();
        // A value built in the frame, referencing a senior base noun.
        let frame_built = T(&mut slab, &[D(42), base_anchor]);
        // Intern it into "base" (as a long-lived store would).
        let interned = unsafe { slab.copy_to_base(frame_built) };
        // Pop WITHOUT listing `interned`/`frame_built` as roots — only an
        // unrelated dummy. The interned copy must still be valid.
        let mut roots = [D(0)];
        unsafe { slab.pop_frame_preserving(&mut roots) };
        assert!(slab.frames.is_empty());

        // Force reuse of the reclaimed frame addresses.
        for i in 0..50_000u64 {
            let _ = T(&mut slab, &[D(i), D(i)]);
        }

        let space = slab.noun_space();
        let ic = interned
            .in_space(&space)
            .as_cell()
            .expect("interned is a cell");
        assert_eq!(ic.head().as_atom().unwrap().as_u64().unwrap(), 42);
        let anchor = ic.tail().as_cell().expect("anchor is a cell");
        assert_eq!(anchor.head().as_atom().unwrap().as_u64().unwrap(), 1);
        assert_eq!(anchor.tail().as_atom().unwrap().as_u64().unwrap(), 2);
        // The senior base anchor was shared, not duplicated.
        assert!(
            unsafe { ic.tail().noun().raw_equals(&base_anchor) },
            "copy_to_base should share senior base nodes, not copy them"
        );
    }

    #[test]
    #[cfg_attr(miri, ignore = "memfd_create unsupported in Miri")]
    fn with_brand_reads_slab_nouns() {
        // The slab-side entry to NounSpace::with_brand: branded handles
        // resolve this slab's nouns for read-side traversal. (The brand's
        // no-mix / no-escape guarantees are compile-time, exercised by the
        // doc-tests on NounSpace::with_brand.)
        let mut slab: NounSlab = NounSlab::new();
        let cell = T(&mut slab, &[D(5), D(23)]);
        let (head, tail) = slab.with_brand(|bspace| {
            let root = bspace
                .handle(cell)
                .as_cell()
                .expect("branded slab root is a cell");
            let head = root
                .head()
                .as_atom()
                .expect("head atom")
                .as_u64()
                .expect("head u64");
            let tail = root
                .tail()
                .as_atom()
                .expect("tail atom")
                .as_u64()
                .expect("tail u64");
            (head, tail)
        });
        assert_eq!(head, 5);
        assert_eq!(tail, 23);
    }

    #[test]
    #[cfg_attr(miri, ignore = "memfd_create unsupported in Miri")]
    fn test_jam() {
        let mut slab: NounSlab = NounSlab::new();
        let slab_noun = T(
            &mut slab,
            &[D(tas!(b"request")), D(tas!(b"block")), D(tas!(b"by-id")), D(0)],
        );
        slab.set_root(slab_noun);
        let jammed: Vec<u8> = slab.jam().to_vec();
        println!("jammed: {:?}", jammed);

        let mut stack = NockStack::new(NOCK_STACK_SIZE_TINY, 0);
        let stack_noun = slab.copy_to_stack(&mut stack);
        let space = stack.noun_space();
        let mut nockvm_jammed: Vec<u8> = nockvm::serialization::jam(&mut stack, stack_noun)
            .in_space(&space)
            .as_ne_bytes()
            .to_vec();
        let nockvm_suffix: Vec<u8> = nockvm_jammed.split_off(jammed.len());
        println!("nockvm_jammed: {:?}", nockvm_jammed);

        assert_eq!(jammed, nockvm_jammed, "Jammed results should be identical");
        assert!(
            nockvm_suffix.iter().all(|b| { *b == 0 }),
            "Extra bytes in nockvm jam should all be 0"
        );
    }

    #[test]
    #[cfg_attr(miri, ignore = "memfd_create unsupported in Miri")]
    fn test_jam_cue_roundtrip() {
        let mut original_slab: NounSlab = NounSlab::new();
        let original_noun = T(&mut original_slab, &[D(5), D(23)]);
        println!("original_noun: {:?}", original_noun);
        original_slab.set_root(original_noun);

        // Jam the original noun
        let jammed: Vec<u8> = original_slab.jam().to_vec();

        // Cue the jammed data into a new slab
        let mut cued_slab: NounSlab = NounSlab::new();
        let cued_noun = cued_slab
            .cue_into(jammed.into())
            .expect("Cue should succeed");

        println!("cued_noun: {:?}", cued_noun);

        // Compare the original and cued nouns
        let mut ranges = original_slab.ptr_ranges();
        ranges.extend(cued_slab.ptr_ranges());
        let space = NounSpace::empty().with_extra_ptr_ranges(ranges);
        assert!(
            noun_equality(
                unsafe { original_slab.root() }.in_space(&space),
                cued_noun.in_space(&space),
            ),
            "Original and cued nouns should be equal"
        );
    }

    #[test]
    #[cfg_attr(miri, ignore = "deep chain is slow under miri")]
    fn modify_survives_deep_chain_on_worker_stack() {
        // A jammed right-leaning chain of 60,000 cells, cued and re-rooted
        // through `modify`, must fit within the worker thread's stack.
        let (jammed, depth): (std::sync::Arc<Vec<u8>>, usize) = {
            let mut stack = NockStack::new(NOCK_STACK_SIZE_TINY, 0);
            let depth = 60_000usize;
            let mut noun = D(0);
            for _ in 0..depth {
                noun = T(&mut stack, &[D(1), noun]);
            }
            let mut slab: NounSlab = NounSlab::new();
            slab.copy_into(noun, &stack.noun_space());
            let bytes = slab.jam().to_vec();
            (std::sync::Arc::new(bytes), depth)
        };

        // 2 MB stack — the tokio worker size class the network decoder
        // runs on.
        let child = std::thread::Builder::new()
            .stack_size(2 * 1024 * 1024)
            .spawn(move || {
                let mut slab: NounSlab = NounSlab::new();
                let noun = slab
                    .cue_into(Bytes::copy_from_slice(&jammed))
                    .expect("cue_into is iterative and must not overflow");
                slab.set_root(noun);
                // Network-equivalent sink: modify -> rehome walk.
                slab.modify(|response_noun| vec![D(tas!(b"fact")), D(0), response_noun]);
                depth
            })
            .expect("spawn worker thread");

        let completed = child.join().expect("modify must not overflow the stack");
        assert_eq!(completed, depth);
    }

    #[test]
    fn test_cue_into_rejects_truncated_atom_without_panicking() {
        let mut slab: NounSlab = NounSlab::new();

        let result = catch_unwind(AssertUnwindSafe(|| {
            slab.cue_into(Bytes::copy_from_slice(&[0; 13]))
        }));

        assert!(result.is_ok(), "truncated jam input must not panic");
        assert!(matches!(
            result.expect("catch_unwind result"),
            Err(CueError::TruncatedBuffer)
        ));
    }

    #[test]
    fn test_cue_into_rejects_atom_size_larger_than_payload_before_allocating() {
        const PAYLOAD: &[u8] = &[
            0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0xfe, 0xfd, 0xff, 0xff, 0xff, 0xff,
            0xff, 0xff, 0x01,
        ];
        let mut slab: NounSlab<NockJammer> = NounSlab::new();

        let result = catch_unwind(AssertUnwindSafe(|| {
            slab.cue_into(Bytes::from_static(PAYLOAD))
        }));

        assert!(result.is_ok(), "declared atom size must not panic");
        assert!(matches!(
            result.expect("catch_unwind result"),
            Err(CueError::TruncatedBuffer)
        ));
    }

    #[test]
    fn test_cue_into_rejects_oversized_size_prefix_without_panicking() {
        let mut atom_payload = vec![0; 18];
        atom_payload[8] = 0x04;
        let mut backref_payload = vec![0; 17];
        backref_payload[0] = 0x03;
        backref_payload[8] = 0x08;

        for payload in [atom_payload, backref_payload] {
            let mut slab: NounSlab = NounSlab::new();
            let result = catch_unwind(AssertUnwindSafe(|| slab.cue_into(Bytes::from(payload))));

            assert!(result.is_ok(), "oversized size prefix must not panic");
            assert!(matches!(
                result.expect("catch_unwind result"),
                Err(CueError::BackrefTooBig)
            ));
        }
    }

    #[test]
    fn test_cue_into_enforces_node_limit_before_unbounded_growth() {
        let mut source: NounSlab = NounSlab::new();
        let mut noun = D(0);
        for value in 1..=16 {
            noun = T(&mut source, &[D(value), noun]);
        }
        source.set_root(noun);

        let jammed = source.jam();
        let mut destination: NounSlab = NounSlab::new();
        let result = destination.cue_into_with_max_nodes(jammed.clone(), 8);

        assert!(matches!(
            result,
            Err(CueError::NodeLimitExceeded { max_nodes: 8 })
        ));

        let mut within_limit: NounSlab = NounSlab::new();
        within_limit
            .cue_into_with_max_nodes(jammed, 33)
            .expect("decoder should accept a noun exactly at the node limit");
    }

    #[test]
    fn test_cue_into_counts_shared_subtree_depth_at_each_use() {
        let mut source: NounSlab = NounSlab::new();
        let shared = T(&mut source, &[D(10), D(11), D(12)]);
        let root = T(&mut source, &[shared, D(13), shared]);
        source.set_root(root);
        let jammed = source.jam();

        // The same depth-two subtree is serialized first at depth one,
        // then referenced at depth two. Its deepest leaf is at depth four.
        let mut decoded = NounSlab::new();
        decoded
            .cue_into_with_limits(jammed.clone(), 9, 4)
            .expect("shared noun should fit exactly at both limits");
        assert!(slab_equality(&source, &decoded));
        assert!(matches!(
            NounSlab::new().cue_into_with_limits(jammed, 9, 3),
            Err(CueError::DepthLimitExceeded { max_depth: 3 })
        ));
    }

    #[test]
    #[cfg_attr(miri, ignore = "memfd_create unsupported in Miri")]
    fn test_complex_noun() {
        let mut slab: NounSlab = NounSlab::new();
        let complex_noun = T(
            &mut slab,
            &[D(tas!(b"request")), D(tas!(b"block")), D(tas!(b"by-id")), D(0)],
        );
        slab.set_root(complex_noun);

        let jammed = slab.jam();
        let mut cued_slab: NounSlab = NounSlab::new();
        let cued_noun = cued_slab.cue_into(jammed).expect("Cue should succeed");

        let mut ranges = slab.ptr_ranges();
        ranges.extend(cued_slab.ptr_ranges());
        let space = NounSpace::empty().with_extra_ptr_ranges(ranges);
        assert!(
            noun_equality(
                unsafe { slab.root() }.in_space(&space),
                cued_noun.in_space(&space),
            ),
            "Complex nouns should be equal after jam/cue roundtrip"
        );
    }

    #[test]
    fn cue_unaligned_atom_words_and_backrefs() {
        for width in [1usize, 7, 8, 9, 62, 63, 64, 65, 127, 128, 129, 257, 4097] {
            let mut payload = vec![0xa5; width.div_ceil(8)];
            let high = 1_u8 << ((width - 1) % 8);
            *payload.last_mut().unwrap() = high | (0x55 & (high - 1));
            let payload = Bytes::from(payload);
            for prefix in 8..16 {
                let mut source: NounSlab = NounSlab::new();
                let atom = Atom::from_bytes(&mut source, &payload).as_noun();
                let root = T(&mut source, &[D(1 << prefix), atom, atom]);
                source.set_root(root);
                let mut decoded: NounSlab = NounSlab::new();
                let result = decoded.cue_into(source.jam()).unwrap();
                let mut ranges = source.ptr_ranges();
                ranges.extend(decoded.ptr_ranges());
                let space = NounSpace::empty().with_extra_ptr_ranges(ranges);
                assert!(
                    noun_equality(root.in_space(&space), result.in_space(&space)),
                    "width={width}, prefix={prefix}"
                );
            }
        }
    }

    #[test]
    #[cfg_attr(miri, ignore = "memfd_create unsupported in Miri")]
    fn test_indirect_atoms() {
        let mut slab: NounSlab = NounSlab::new();
        let large_number = u64::MAX as u128 + 1;
        let large_number_bytes = Bytes::from(large_number.to_le_bytes().to_vec());
        let indirect_atom = Atom::from_bytes(&mut slab, &large_number_bytes);
        let noun_with_indirect = T(&mut slab, &[D(1), indirect_atom.as_noun(), D(2)]);
        println!("noun_with_indirect: {:?}", noun_with_indirect);
        slab.set_root(noun_with_indirect);

        let jammed = slab.jam();
        let mut cued_slab: NounSlab = NounSlab::new();
        let cued_noun = cued_slab.cue_into(jammed).expect("Cue should succeed");
        println!("cued_noun: {:?}", cued_noun);

        let mut ranges = slab.ptr_ranges();
        ranges.extend(cued_slab.ptr_ranges());
        let space = NounSpace::empty().with_extra_ptr_ranges(ranges);
        assert!(
            noun_equality(
                noun_with_indirect.in_space(&space),
                cued_noun.in_space(&space),
            ),
            "Nouns with indirect atoms should be equal after jam/cue roundtrip"
        );
    }

    #[test]
    #[cfg_attr(miri, ignore = "memfd_create unsupported in Miri")]
    fn test_tas_macro() {
        let mut slab: NounSlab = NounSlab::new();
        let tas_noun = T(
            &mut slab,
            &[D(tas!(b"foo")), D(tas!(b"bar")), D(tas!(b"baz"))],
        );
        slab.set_root(tas_noun);

        let jammed = slab.jam();
        let mut cued_slab: NounSlab = NounSlab::new();
        let cued_noun = cued_slab.cue_into(jammed).expect("Cue should succeed");

        let mut ranges = slab.ptr_ranges();
        ranges.extend(cued_slab.ptr_ranges());
        let space = NounSpace::empty().with_extra_ptr_ranges(ranges);
        assert!(
            noun_equality(
                unsafe { slab.root() }.in_space(&space),
                cued_noun.in_space(&space),
            ),
            "Nouns with tas! macros should be equal after jam/cue roundtrip"
        );
    }

    #[test]
    #[cfg_attr(miri, ignore = "memfd_create unsupported in Miri")]
    fn test_cue_from_file() {
        use std::fs::File;
        use std::io::Read;
        use std::path::Path;

        use bytes::Bytes;

        // Path to the test file
        // For Bazel builds, we use the test-jams directory from the environment
        #[cfg(feature = "bazel_build")]
        let file_path = match std::env::var("TEST_JAMS_DIR") {
            Ok(dir) => format!("{}/cue-test.jam", dir),
            Err(_) => String::from("test-jams/cue-test.jam"),
        };

        // For Cargo builds, we use the regular path
        #[cfg(not(feature = "bazel_build"))]
        let file_path = "test-jams/cue-test.jam";

        // Check if the file exists
        if !Path::new(&file_path).exists() {
            println!("Test file not found at {}, skipping test", file_path);
            return; // Skip the test if the file doesn't exist
        }

        // Read the jammed data from the file
        let mut file = File::open(file_path).expect("Failed to open file");
        let mut jammed_data = Vec::new();
        file.read_to_end(&mut jammed_data)
            .expect("Failed to read file");
        let jammed = Bytes::from(jammed_data);

        // Create a new NounSlab and attempt to cue the data
        let mut slab: NounSlab = NounSlab::new();
        let result = slab.cue_into(jammed);

        // Assert that cue_into does not return an error
        assert!(
            result.is_ok(),
            "cue_into returned an error: {:?}",
            result.err()
        );
    }

    #[test]
    #[cfg_attr(miri, ignore = "memfd_create unsupported in Miri")]
    fn test_cyclic_structure() {
        let mut slab: NounSlab = NounSlab::new();

        // Create a jammed representation of a cyclic structure
        // [0 *] where * refers back to the entire cell, i.e. 0b11110001
        let mut jammed = BitVec::<u8, Lsb0>::new();
        jammed.extend_from_bitslice(bits![u8, Lsb0; 1, 1, 1]); //Backref to the entire structure
        jammed.extend_from_bitslice(bits![u8, Lsb0; 1, 0 ,0]); // Atom 0
        jammed.extend_from_bitslice(bits![u8, Lsb0; 0, 1]); // Cell

        let jammed_bytes = Bytes::from(jammed.into_vec());

        let result = slab.cue_into(jammed_bytes);
        assert!(
            result.is_err(),
            "Expected error due to cyclic structure, but cue_into completed successfully"
        );
        if let Err(e) = result {
            println!("Error type: {:?}", e);
            assert!(
                matches!(e, CueError::BadBackref),
                "Expected CueError::BadBackref, but got a different error"
            );
        }
    }

    #[test]
    #[cfg_attr(miri, ignore = "memfd_create unsupported in Miri")]
    fn test_cue_simple_cell() {
        let mut slab: NounSlab = NounSlab::new();

        // Create a jammed representation of [1 0] by hand
        let mut jammed = BitVec::<u8, Lsb0>::new();
        jammed.extend_from_bitslice(bits![u8, Lsb0; 1, 0, 0, 0, 1, 1, 0, 1]); // 0b10110001

        let jammed_bytes = Bytes::from(jammed.into_vec());

        let result = slab.cue_into(jammed_bytes);
        assert!(result.is_ok(), "cue_into should succeed");
        if let Ok(cued_noun) = result {
            let expected_noun = T(&mut slab, &[D(1), D(0)]);
            let space = slab.noun_space();
            assert!(
                noun_equality(cued_noun.in_space(&space), expected_noun.in_space(&space),),
                "Cued noun should equal [1 0]"
            );
        }
    }

    #[test]
    #[cfg_attr(miri, ignore = "memfd_create unsupported in Miri")]
    fn test_cell_construction_for_noun_slab() {
        let mut slab: NounSlab = NounSlab::new();
        let (cell, cell_mem_ptr) = unsafe { Cell::new_raw_mut(&mut slab) };
        let space = slab.noun_space();
        let cell_mem_ptr = cell_mem_ptr as *const CellMemory;
        let cell_ptr = cell
            .in_space(&space)
            .cell()
            .stack_memory_pointer()
            .expect("cell not in stack");
        assert!(cell_mem_ptr == cell_ptr);
    }

    #[test]
    #[cfg_attr(miri, ignore = "memfd_create unsupported in Miri")]
    fn test_noun_slab_copy_into() {
        let mut slab: NounSlab = NounSlab::new();
        let test_noun = T(&mut slab, &[D(5), D(23)]);
        slab.set_root(test_noun);
        let mut copy_slab: NounSlab = NounSlab::new();
        let space = slab.noun_space();
        copy_slab.copy_into(test_noun, &space);
    }

    #[test]
    fn copy_into_preserves_source_cached_mugs() {
        let mut slab: NounSlab = NounSlab::new();
        let cell = T(&mut slab, &[D(5), D(23)]);
        let atom = Atom::from_bytes(&mut slab, &Bytes::from_static(b"large-indirect-atom"));
        let atom_noun = atom.as_noun();
        let space = slab.noun_space();
        let atom_mug = calc_atom_mug_u32(atom, &space);
        let cell_mug = {
            let cell_handle = cell
                .in_space(&space)
                .as_cell()
                .expect("source cell should be allocated");
            let head_mug = get_mug(cell_handle.head().noun(), &space).expect("head mug");
            let tail_mug = get_mug(cell_handle.tail().noun(), &space).expect("tail mug");
            unsafe { calc_cell_mug_u32(head_mug, tail_mug, &space) }
        };

        unsafe {
            let mut cell_allocated = cell.as_allocated().expect("cell should be allocated");
            set_mug(&mut cell_allocated, cell_mug, &space);
            let mut atom_allocated = atom_noun
                .as_allocated()
                .expect("indirect atom should be allocated");
            set_mug(&mut atom_allocated, atom_mug, &space);
        }

        let root = T(&mut slab, &[cell, atom_noun]);
        let space = slab.noun_space();
        let mut copy_slab: NounSlab = NounSlab::new();
        let copied = copy_slab.copy_into(root, &space);
        let copied_space = copy_slab.noun_space();
        let copied_cell = copied
            .in_space(&copied_space)
            .as_cell()
            .expect("copied root should be a cell");

        assert_eq!(
            get_mug(copied_cell.head().noun(), &copied_space),
            Some(cell_mug)
        );
        assert_eq!(
            get_mug(copied_cell.tail().noun(), &copied_space),
            Some(atom_mug)
        );
    }

    #[test]
    #[cfg_attr(miri, ignore = "memfd_create unsupported in Miri")]
    fn test_modify_with_imports3_uses_imported_nouns_and_preserves_root() {
        let mut local_slab: NounSlab = NounSlab::new();
        let local_root = T(&mut local_slab, &[D(42), D(43)]);
        local_slab.set_root(local_root);

        let mut foreign_slab: NounSlab = NounSlab::new();
        let foreign_a = T(&mut foreign_slab, &[D(1), D(2)]);
        let foreign_b = T(&mut foreign_slab, &[D(3), D(4)]);
        let foreign_c = T(&mut foreign_slab, &[D(5), D(6)]);
        foreign_slab.set_root(foreign_c);
        let foreign_space = foreign_slab.noun_space();

        local_slab.modify_with_imports3(
            |(import_a, import_b, import_c), root| vec![root, import_a, import_b, import_c, D(0)],
            (foreign_a, foreign_b, foreign_c),
            &foreign_space,
        );

        let local_space = local_slab.noun_space();
        let elems: Vec<Noun> = unsafe { *local_slab.root() }
            .in_space(&local_space)
            .list_iter()
            .map(|handle| handle.noun())
            .collect();

        assert_eq!(
            elems.len(),
            4,
            "modified slab should contain root plus 3 imports"
        );
        assert!(
            unsafe { elems[0].raw_equals(&local_root) },
            "closure should receive the original slab root"
        );
        let imported_a_slab: NounSlab = NounSlab::from_noun(elems[1], &local_space);
        let imported_b_slab: NounSlab = NounSlab::from_noun(elems[2], &local_space);
        let imported_c_slab: NounSlab = NounSlab::from_noun(elems[3], &local_space);
        let expected_a_slab: NounSlab = NounSlab::from_noun(foreign_a, &foreign_space);
        let expected_b_slab: NounSlab = NounSlab::from_noun(foreign_b, &foreign_space);
        let expected_c_slab: NounSlab = NounSlab::from_noun(foreign_c, &foreign_space);
        assert!(
            slab_equality(&imported_a_slab, &expected_a_slab),
            "first imported noun should match structurally"
        );
        assert!(
            slab_equality(&imported_b_slab, &expected_b_slab),
            "second imported noun should match structurally"
        );
        assert!(
            slab_equality(&imported_c_slab, &expected_c_slab),
            "third imported noun should match structurally"
        );
        assert!(
            !unsafe { elems[1].raw_equals(&foreign_a) },
            "first imported noun should be copied into the destination slab"
        );
        assert!(
            !unsafe { elems[2].raw_equals(&foreign_b) },
            "second imported noun should be copied into the destination slab"
        );
        assert!(
            !unsafe { elems[3].raw_equals(&foreign_c) },
            "third imported noun should be copied into the destination slab"
        );
    }

    #[test]
    #[cfg_attr(miri, ignore = "memfd_create unsupported in Miri")]
    fn test_modify_rehomes_foreign_children_into_destination_slab() {
        let mut local_slab: NounSlab = NounSlab::new();
        let local_root = T(&mut local_slab, &[D(42), D(43)]);
        local_slab.set_root(local_root);

        let mut foreign_slab: NounSlab = NounSlab::new();
        let foreign_root = T(&mut foreign_slab, &[D(1), D(2)]);
        foreign_slab.set_root(foreign_root);
        let foreign_space = foreign_slab.noun_space();

        local_slab.modify(|root| vec![root, foreign_root, D(0)]);

        let local_space = local_slab.noun_space();
        let elems: Vec<Noun> = unsafe { *local_slab.root() }
            .in_space(&local_space)
            .list_iter()
            .map(|handle| handle.noun())
            .collect();

        assert_eq!(
            elems.len(),
            2,
            "modified slab should contain 2 list elements"
        );
        assert!(
            unsafe { elems[0].raw_equals(&local_root) },
            "closure should receive the original slab root"
        );
        let imported_slab: NounSlab = NounSlab::from_noun(elems[1], &local_space);
        let expected_slab: NounSlab = NounSlab::from_noun(foreign_root, &foreign_space);
        assert!(
            slab_equality(&imported_slab, &expected_slab),
            "foreign child should be copied structurally into the destination slab"
        );
        assert!(
            !unsafe { elems[1].raw_equals(&foreign_root) },
            "foreign child should not retain the foreign slab pointer"
        );
    }

    #[test]
    #[cfg_attr(miri, ignore = "memfd_create unsupported in Miri")]
    fn test_modify_noun_rehomes_mixed_local_root() {
        let mut local_slab: NounSlab = NounSlab::new();
        let local_root = T(&mut local_slab, &[D(42), D(43)]);
        local_slab.set_root(local_root);

        let mut foreign_slab: NounSlab = NounSlab::new();
        let foreign_root = T(&mut foreign_slab, &[D(1), D(2)]);
        foreign_slab.set_root(foreign_root);
        let foreign_space = foreign_slab.noun_space();

        let mixed_root = T(&mut local_slab, &[local_root, foreign_root, D(0)]);
        local_slab.modify_noun(|_| mixed_root);

        let local_space = local_slab.noun_space();
        let elems: Vec<Noun> = unsafe { *local_slab.root() }
            .in_space(&local_space)
            .list_iter()
            .map(|handle| handle.noun())
            .collect();

        assert_eq!(
            elems.len(),
            2,
            "modified slab should contain 2 list elements"
        );
        assert!(
            unsafe { elems[0].raw_equals(&local_root) },
            "local root should be preserved"
        );
        let imported_slab: NounSlab = NounSlab::from_noun(elems[1], &local_space);
        let expected_slab: NounSlab = NounSlab::from_noun(foreign_root, &foreign_space);
        assert!(
            slab_equality(&imported_slab, &expected_slab),
            "modify_noun should re-home foreign descendants before setting the root"
        );
        assert!(
            !unsafe { elems[1].raw_equals(&foreign_root) },
            "foreign child should not retain the foreign slab pointer"
        );
    }

    #[test]
    #[cfg_attr(miri, ignore = "memfd_create unsupported in Miri")]
    fn test_from_array_rehomes_foreign_children_into_destination_slab() {
        let mut foreign_slab: NounSlab = NounSlab::new();
        let foreign_root = T(&mut foreign_slab, &[D(1), D(2)]);
        foreign_slab.set_root(foreign_root);
        let foreign_space = foreign_slab.noun_space();

        let slab: NounSlab = [D(7), foreign_root, D(0)].into();
        let local_space = slab.noun_space();
        let elems: Vec<Noun> = unsafe { *slab.root() }
            .in_space(&local_space)
            .list_iter()
            .map(|handle| handle.noun())
            .collect();

        assert_eq!(elems.len(), 2, "slab root should be a 2-element list");
        assert!(
            unsafe { elems[0].raw_equals(&D(7)) },
            "first list element should remain direct"
        );
        let imported_slab: NounSlab = NounSlab::from_noun(elems[1], &local_space);
        let expected_slab: NounSlab = NounSlab::from_noun(foreign_root, &foreign_space);
        assert!(
            slab_equality(&imported_slab, &expected_slab),
            "foreign child should be copied structurally into the destination slab"
        );
        assert!(
            !unsafe { elems[1].raw_equals(&foreign_root) },
            "foreign child should not retain the foreign slab pointer"
        );
    }

    #[test]
    #[cfg_attr(miri, ignore = "memfd_create unsupported in Miri")]
    fn test_set_root_rejects_roots_outside_slab() {
        let mut local_slab: NounSlab = NounSlab::new();
        let local_root = T(&mut local_slab, &[D(1), D(2)]);
        local_slab.set_root(local_root);
        assert!(unsafe { local_slab.root().raw_equals(&local_root) });

        let mut foreign_slab: NounSlab = NounSlab::new();
        let foreign_root = T(&mut foreign_slab, &[D(3), D(4)]);
        assert_set_root_rejects(foreign_root);

        let mut stack = NockStack::new(NOCK_STACK_SIZE_TINY, 0);
        let stack_root = Cell::new(&mut stack, D(5), D(6)).as_noun();
        assert_set_root_rejects(stack_root);

        let tempdir = TempDir::new().expect("create temp dir for PMA");
        let pma_path = tempdir.path().join("set-root-test.pma");
        let mut pma = Pma::new(1 << 10, pma_path).expect("create test PMA");
        let mut pma_root = Cell::new(&mut stack, D(7), D(8)).as_noun();
        unsafe {
            pma_root.copy_to_pma(&stack, &mut pma);
        }
        let pma_space = NounSpace::pma_only(&pma);
        assert!(matches!(
            pma_root.in_space(&pma_space).repr(),
            NounRepr::Cell(AllocLocation::PmaOffset)
        ));
        assert_set_root_rejects(pma_root);
    }

    // Fails in Miri
    // #[test]
    // fn test_alloc_cell_for_noun_slab_uninit() {
    //     let mut slab = NounSlab::new();
    //     let cell_ptr = unsafe { slab.alloc_cell() };
    //     let cell: Cell = unsafe { Cell::from_raw_pointer(cell_ptr) };
    //     unsafe { assert_eq!(cell.head().as_raw(), 0) };
    // }

    #[test]
    fn test_alloc_cell_for_noun_slab_set_value() {
        let mut slab: NounSlab = NounSlab::new();
        let mut i = 0;
        while i < 100 {
            let cell_ptr = unsafe { slab.alloc_cell() };
            let cell_memory = CellMemory {
                metadata: 0,
                head: D(i),
                tail: D(i + 1),
            };
            unsafe { (*cell_ptr) = cell_memory };
            i += 1;
            println!("allocation_start: {:?}", slab.current.allocation_start);
        }
        // let cell_ptr = unsafe { slab.alloc_cell() };
        // // Set the cell_ptr to a value
        // let cell_memory = CellMemory { metadata: 0, head: D(5), tail: D(23) };
        // unsafe { (*cell_ptr) = cell_memory };
        // let cell: Cell = unsafe { Cell::from_raw_pointer(cell_ptr) };
        // unsafe { assert_eq!(cell.head().as_raw(), 5) };
    }

    #[test]
    #[cfg_attr(miri, ignore = "memfd_create unsupported in Miri")]
    fn test_nounslab_modify() {
        let mut slab: NounSlab = NounSlab::new();
        slab.modify(|root| vec![D(0), D(tas!(b"bind")), root]);
        let mut test_slab: NounSlab = NounSlab::new();
        let test_noun = T(&mut test_slab, &[D(0), D(tas!(b"bind")), D(0)]);
        let mut ranges = slab.ptr_ranges();
        ranges.extend(test_slab.ptr_ranges());
        let space = NounSpace::empty().with_extra_ptr_ranges(ranges);
        noun_equality(slab.root.in_space(&space), test_noun.in_space(&space));
        // let peek_res = unsafe { bind_slab.root_owned() };
        // let bind_noun = T(&mut bind_slab, &[D(pid), D(tas!(b"bind")), peek_res]);
    }

    #[test]
    #[cfg_attr(miri, ignore = "memfd_create unsupported in Miri")]
    fn slab_jam_head_nested_spine_is_linear_time() {
        let mut slab: NounSlab<NockJammer> = NounSlab::new();
        let depth = 40_000usize;
        let mut noun = D(0);
        for _ in 0..depth {
            noun = Cell::new(&mut slab, noun, D(0)).as_noun();
        }
        slab.set_root(noun);
        let start = std::time::Instant::now();
        let bytes = slab.jam();
        let elapsed = start.elapsed();
        eprintln!(
            "NockJammer::jam depth={depth} len={} elapsed={elapsed:?}",
            bytes.len()
        );
        assert!(
            elapsed < std::time::Duration::from_millis(250),
            "NockJammer::jam on {depth}-deep head-nested spine took {elapsed:?} (quadratic blowup)"
        );
    }

    #[test]
    fn cue_with_logical_budget_rejects_diamond_dag_amplification() {
        // Build a depth-40 diamond DAG: only ~121 encoded positions and depth 40,
        // but 2^41 - 1 expanded logical nodes.
        let mut src: NounSlab<NockJammer> = NounSlab::new();
        let mut node = D(0);
        for _ in 0..40 {
            node = Cell::new(&mut src, node, node).as_noun();
        }
        src.set_root(node);
        let jammed = src.jam();

        // Physical node & depth budgets alone would accept it.
        let mut dst_unbounded: NounSlab<NockJammer> = NounSlab::new();
        let mut rem = 10_000;
        dst_unbounded
            .cue_into_with_node_budget(&jammed, &mut rem, 256)
            .expect("physical node and depth budgets alone accept small diamond DAG");

        // Logical node cap rejects exponential expansion immediately.
        let mut dst: NounSlab<NockJammer> = NounSlab::new();
        let mut rem_logical = 10_000;
        let err = dst
            .cue_into_with_node_and_logical_budget(&jammed, &mut rem_logical, 256, 100_000)
            .expect_err("logical node cap must reject diamond DAG");
        assert!(matches!(
            err,
            CueError::LogicalNodeLimitExceeded {
                max_logical_nodes: 100_000
            }
        ));

        // Moderate depth-10 diamond DAG (2^11 - 1 = 2,047 logical nodes) fits an exact cap.
        let mut small_src: NounSlab<NockJammer> = NounSlab::new();
        let mut small = D(0);
        for _ in 0..10 {
            small = Cell::new(&mut small_src, small, small).as_noun();
        }
        small_src.set_root(small);
        let small_jammed = small_src.jam();

        let mut ok_dst: NounSlab<NockJammer> = NounSlab::new();
        let mut ok_rem = 1_000;
        ok_dst
            .cue_into_with_node_and_logical_budget(&small_jammed, &mut ok_rem, 64, 2_047)
            .expect("exact logical node count 2^11 - 1 must pass");

        let mut fail_dst: NounSlab<NockJammer> = NounSlab::new();
        let mut fail_rem = 1_000;
        let err = fail_dst
            .cue_into_with_node_and_logical_budget(&small_jammed, &mut fail_rem, 64, 2_046)
            .expect_err("one below exact logical node count must fail");
        assert!(matches!(
            err,
            CueError::LogicalNodeLimitExceeded {
                max_logical_nodes: 2_046
            }
        ));
    }
    // // This test _should_ fail under Miri
    // #[test]
    // #[should_panic(expected = "error: Undefined Behavior: using uninitialized data, but this operation requires initialized memory")]
    // fn test_raw_alloc() {
    //     let layout = Layout::array::<u64>(512).unwrap_or_else(|| panic!("Panicked at {}:{} (git sha: {:?})", file!(), line!(), option_env!("GIT_SHA")));
    //     let slab = unsafe { NounSlab::raw_alloc(layout) };
    //     assert!(!slab.is_null());
    //     // cast doesn't hide it from Miri
    //     let new_slab_u64 = slab as *mut u64;
    //     let _huh = unsafe { *new_slab_u64 };
    //     unsafe { std::alloc::dealloc(slab, layout) };
    // }
}
