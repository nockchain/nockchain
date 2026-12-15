use nockvm::noun::{Atom, Noun, NounAllocator, D, T};

use crate::utils::make_tas;

/// Standardized wire format for kernel interaction.
pub trait Wire: Sized {
    /// Protocol version
    const VERSION: u64;

    /// Driver/Module identifier
    const SOURCE: &'static str;

    /// Get wire for this driver. Specific implementations can add more tags to the wire as they wish but the default is just [`Self::SOURCE`] and [`Self::VERSION`].
    fn to_wire(&self) -> WireRepr {
        WireRepr::no_tags(Self::SOURCE, Self::VERSION)
    }
}

/// Converts a wire to a Noun by allocating it on the kernel's stack.
pub(crate) fn wire_to_noun<A: NounAllocator>(stack: &mut A, wire: &WireRepr) -> Noun {
    let source_atom = make_tas(stack, &wire.source).as_noun();
    let version_atom: Noun = Atom::new(stack, wire.version).as_noun();
    if wire.tags.is_empty() {
        T(stack, &[source_atom, version_atom, D(0)])
    } else {
        let mut wire_noun = Vec::with_capacity(wire.tags.len() + 3);
        wire_noun.push(source_atom);
        wire_noun.push(version_atom);
        for tag in &wire.tags {
            wire_noun.push(tag.as_noun(stack));
        }
        wire_noun.push(D(0));

        T(stack, &wire_noun)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WireTag {
    Direct(u64),
    String(String),
}

impl WireTag {
    pub fn as_noun<A: NounAllocator>(&self, stack: &mut A) -> Noun {
        match self {
            WireTag::Direct(d) => Atom::new(stack, *d).as_noun(),
            WireTag::String(s) => make_tas(stack, s).as_noun(),
        }
    }
}

impl std::fmt::Display for WireTag {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            WireTag::Direct(d) => write!(f, "{}", d),
            WireTag::String(s) => write!(f, "{}", s),
        }
    }
}

impl From<u8> for WireTag {
    fn from(d: u8) -> Self {
        WireTag::Direct(d as u64)
    }
}
impl From<String> for WireTag {
    fn from(s: String) -> Self {
        WireTag::String(s)
    }
}

impl From<u64> for WireTag {
    fn from(d: u64) -> Self {
        WireTag::Direct(d)
    }
}

impl From<&u64> for WireTag {
    fn from(d: &u64) -> Self {
        WireTag::Direct(*d)
    }
}

impl From<&str> for WireTag {
    fn from(s: &str) -> Self {
        WireTag::String(s.to_string())
    }
}

/// WireRepr is intended to make the default scenario (no custom tags beyond source and version) not allocate on the heap up-front.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WireRepr {
    pub source: std::borrow::Cow<'static, str>,
    pub version: u64,
    pub tags: Vec<WireTag>,
}

impl WireRepr {
    /// The source is owned: driver-supplied sources borrow `'static` string
    /// constants, while transports fed by untrusted clients (the private
    /// gRPC wire conversion) own their per-request strings so they are
    /// freed with the wire instead of living for the rest of the process.
    pub fn new(
        source: impl Into<std::borrow::Cow<'static, str>>,
        version: u64,
        tags: Vec<WireTag>,
    ) -> Self {
        WireRepr {
            source: source.into(),
            version,
            tags,
        }
    }
    pub fn no_tags(source: impl Into<std::borrow::Cow<'static, str>>, version: u64) -> Self {
        WireRepr {
            source: source.into(),
            version,
            tags: Vec::new(),
        }
    }
    pub fn tags_as_csv(&self) -> String {
        let mut tags = Vec::with_capacity(self.tags.len() + 2);
        tags.push(self.source.to_string());
        tags.push(self.version.to_string());
        for tag in &self.tags {
            match tag {
                WireTag::Direct(d) => tags.push(d.to_string()),
                WireTag::String(s) => tags.push(s.clone()),
            }
        }
        tags.join(",")
    }
}

/// System wire to use when no other wire is specified
pub struct SystemWire;

impl Wire for SystemWire {
    const VERSION: u64 = 1;
    const SOURCE: &'static str = "sys";
}

#[cfg(test)]
mod tests {
    use nockvm::noun::{NounAllocator, DIRECT_MAX};

    use super::{wire_to_noun, WireRepr, WireTag};
    use crate::noun::slab::NounSlab;

    #[test]
    fn wire_to_noun_handles_u64_above_direct_max_without_panicking() {
        let mut slab: NounSlab = NounSlab::new();
        let wire = WireRepr::new(
            "grpc",
            u64::MAX,
            vec![
                WireTag::Direct(DIRECT_MAX + 1),
                WireTag::Direct(u64::MAX),
                WireTag::String("tag".to_string()),
            ],
        );
        let noun = wire_to_noun(&mut slab, &wire);
        let space = slab.noun_space();
        let cell = noun.in_space(&space).as_cell().expect("wire is a cell");
        let tail = cell.tail().as_cell().expect("wire tail");
        assert_eq!(
            tail.head()
                .as_atom()
                .expect("version atom")
                .as_u64()
                .expect("version u64"),
            u64::MAX
        );
    }
}
