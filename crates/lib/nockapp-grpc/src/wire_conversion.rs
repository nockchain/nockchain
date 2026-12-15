use nockapp::wire::{WireRepr, WireTag as NockAppWireTag};
use nockvm::noun::DIRECT_MAX;

use crate::error::{NockAppGrpcError, Result};
use crate::pb::common::v1::{wire_tag, Wire, WireTag};

/// Convert gRPC Wire to NockApp WireRepr
pub fn grpc_wire_to_nockapp(wire: &Wire) -> Result<WireRepr> {
    let source = match wire.source.as_str() {
        "" => {
            return Err(NockAppGrpcError::InvalidRequest(
                "Wire source cannot be empty".to_string(),
            ))
        }
        // Nock cords strip trailing NUL bytes when encoded as little-endian
        // atoms, so any NUL byte makes wire source comparisons non-injective
        // (e.g. `"libp2p\0"` encodes identically to `"libp2p"`).
        s if s.as_bytes().contains(&0) => {
            return Err(NockAppGrpcError::InvalidRequest(
                "Wire source cannot contain NUL bytes".to_string(),
            ))
        }
        // The client-supplied source is OWNED by the wire and freed with it.
        // The previous per-request `Box::leak` let any client permanently
        // claim node memory (a 4 MiB request leaked ~4 MiB forever).
        s => s.to_string(),
    };

    if wire.version > DIRECT_MAX {
        return Err(NockAppGrpcError::InvalidRequest(
            "Wire version exceeds direct atom range".to_string(),
        ));
    }

    let mut tags = Vec::new();
    for tag in &wire.tags {
        let nockapp_tag = match &tag.value {
            Some(wire_tag::Value::Text(s)) => {
                if s.as_bytes().contains(&0) {
                    return Err(NockAppGrpcError::InvalidRequest(
                        "WireTag text cannot contain NUL bytes".to_string(),
                    ));
                }
                NockAppWireTag::String(s.clone())
            }
            Some(wire_tag::Value::Number(n)) => {
                if *n > DIRECT_MAX {
                    return Err(NockAppGrpcError::InvalidRequest(
                        "WireTag number exceeds direct atom range".to_string(),
                    ));
                }
                NockAppWireTag::Direct(*n)
            }
            None => {
                return Err(NockAppGrpcError::InvalidRequest(
                    "WireTag value is required".to_string(),
                ))
            }
        };
        tags.push(nockapp_tag);
    }

    Ok(WireRepr::new(source, wire.version, tags))
}

/// Convert NockApp WireRepr to gRPC Wire
pub fn nockapp_wire_to_grpc(wire: &WireRepr) -> Wire {
    let tags = wire
        .tags
        .iter()
        .map(|tag| {
            let value = match tag {
                NockAppWireTag::String(s) => wire_tag::Value::Text(s.clone()),
                NockAppWireTag::Direct(n) => wire_tag::Value::Number(*n),
            };
            WireTag { value: Some(value) }
        })
        .collect();

    Wire {
        source: wire.source.to_string(),
        version: wire.version,
        tags,
    }
}

/// Create a gRPC wire for the gRPC driver itself
pub fn create_grpc_wire() -> Wire {
    Wire {
        source: "grpc".to_string(),
        version: 1,
        tags: vec![],
    }
}

/// Create a gRPC wire tagged for unauthenticated public gRPC transaction
/// submissions so the kernel does not treat public resends as local operator
/// re-broadcast requests.
pub fn create_public_grpc_wire() -> Wire {
    Wire {
        source: "grpc".to_string(),
        version: 1,
        tags: vec![WireTag {
            value: Some(wire_tag::Value::Text("public".to_string())),
        }],
    }
}

/// Create a system wire for system operations
pub fn create_system_wire() -> Wire {
    Wire {
        source: "sys".to_string(),
        version: 1,
        tags: vec![],
    }
}

#[cfg(test)]
mod tests {
    use nockvm::noun::DIRECT_MAX;

    use super::grpc_wire_to_nockapp;
    use crate::error::NockAppGrpcError;
    use crate::pb::common::v1::{wire_tag, Wire, WireTag};

    #[test]
    fn grpc_wire_to_nockapp_rejects_version_and_tags_above_direct_max() {
        let ok_wire = Wire {
            source: "grpc".to_string(),
            version: DIRECT_MAX,
            tags: vec![WireTag {
                value: Some(wire_tag::Value::Number(DIRECT_MAX)),
            }],
        };
        assert!(grpc_wire_to_nockapp(&ok_wire).is_ok());

        let bad_version = Wire {
            source: "grpc".to_string(),
            version: DIRECT_MAX + 1,
            tags: vec![],
        };
        assert!(matches!(
            grpc_wire_to_nockapp(&bad_version),
            Err(NockAppGrpcError::InvalidRequest(_))
        ));

        let bad_tag = Wire {
            source: "grpc".to_string(),
            version: 1,
            tags: vec![WireTag {
                value: Some(wire_tag::Value::Number(u64::MAX)),
            }],
        };
        assert!(matches!(
            grpc_wire_to_nockapp(&bad_tag),
            Err(NockAppGrpcError::InvalidRequest(_))
        ));
    }
}
