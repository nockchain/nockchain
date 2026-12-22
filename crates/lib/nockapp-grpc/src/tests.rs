#[cfg(test)]
mod tests {

    #[test]
    fn test_wire_conversion() {
        use crate::wire_conversion::{create_grpc_wire, create_system_wire};

        let grpc_wire = create_grpc_wire();
        assert_eq!(grpc_wire.source, "grpc");
        assert_eq!(grpc_wire.version, 1);
        assert!(grpc_wire.tags.is_empty());

        let sys_wire = create_system_wire();
        assert_eq!(sys_wire.source, "sys");
        assert_eq!(sys_wire.version, 1);
        assert!(sys_wire.tags.is_empty());
    }

    #[test]
    fn grpc_wire_source_has_owned_lifetime() {
        // Converted wire sources are owned by the WireRepr and released with
        // it; driver-created wires may still borrow static source literals.
        use nockapp::wire::WireRepr;

        use crate::pb::common::v1::wire_tag::Value;
        use crate::pb::common::v1::{Wire, WireTag};
        use crate::wire_conversion::grpc_wire_to_nockapp;

        let wire_with_source = |source: &str| Wire {
            source: source.to_string(),
            version: 1,
            tags: vec![WireTag {
                value: Some(Value::Text("poke".to_string())),
            }],
        };

        let big_source = "x".repeat(1 << 20);
        let wire = wire_with_source(&big_source);
        let repr = grpc_wire_to_nockapp(&wire).expect("converts");
        assert_eq!(repr.source.as_ref(), big_source);
        drop(repr);

        for _ in 0..100 {
            let wire = wire_with_source("zk-pow-miner");
            let repr = grpc_wire_to_nockapp(&wire).expect("converts");
            assert_eq!(repr.source.as_ref(), "zk-pow-miner");
        }

        // Driver-style construction still borrows 'static literals.
        let repr = WireRepr::new("sys", 1, vec![]);
        assert_eq!(repr.source.as_ref(), "sys");

        assert!(grpc_wire_to_nockapp(&wire_with_source("")).is_err());
    }

    #[test]
    fn test_error_codes() {
        use crate::pb::common::v1::ErrorCode;

        // Test that error codes are defined
        assert_eq!(ErrorCode::PeekFailed as i32, 2);
        assert_eq!(ErrorCode::PokeFailed as i32, 4);
        assert_eq!(ErrorCode::Timeout as i32, 6);
    }

    // ── WatchEffects streaming RPC integration test ──────────────────
    //
    // Constructs a `NockAppHandle` from raw channels (no real kernel —
    // the in-process effect bus and our manual control of it is the only
    // moving piece), spawns the private gRPC server bound to a free
    // ephemeral port, opens a `WatchEffects` client with a head-atom
    // filter, pushes effects into the broadcast bus, and asserts the
    // client receives only the filter-matching ones.
    #[tokio::test]
    async fn watch_effects_round_trip_with_head_filter() {
        use std::net::{SocketAddr, TcpListener};
        use std::sync::Arc;
        use std::time::Duration;

        use futures::StreamExt;
        use nockapp::driver::{IOAction, NockAppHandle};
        use nockapp::noun::slab::NounSlab;
        use nockapp::NockAppExit;
        use nockvm::noun::{IndirectAtom, NounAllocator, D, T};
        use nockvm_macros::tas;
        use once_cell::sync::Lazy;
        use tokio::sync::{broadcast, mpsc, Mutex};

        use crate::services::private_nockapp::client::PrivateNockAppGrpcClient;
        use crate::services::private_nockapp::server::PrivateNockAppGrpcServer;

        // Singleton metrics — gnort's global registry rejects double-registration.
        // Carry the metrics across tests via Lazy, shared by Arc clone.
        static METRICS: Lazy<Arc<nockapp::nockapp::metrics::NockAppMetrics>> = Lazy::new(|| {
            Arc::new(
                nockapp::nockapp::metrics::NockAppMetrics::register(
                    gnort::global_metrics_registry(),
                )
                .expect("register NockAppMetrics"),
            )
        });

        // ── 1. Bind a TcpListener to discover a free port; drop it; reuse the
        // port for tonic. Tiny race window between drop and rebind, fine for
        // a one-shot test.
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind ephemeral");
        let addr: SocketAddr = listener.local_addr().expect("local_addr");
        drop(listener);
        let server_url = format!("http://{addr}");

        // ── 2. Build a NockAppHandle from raw channels. The broadcast
        // sender we keep here is what we push test effects into;
        // `handle.effect_sender` is a clone, so the server's subscribe()
        // sees the same bus.
        let (action_tx, mut action_rx) = mpsc::channel::<IOAction>(64);
        let (effect_tx, _effect_seed_rx) = broadcast::channel::<NounSlab>(64);
        let effect_tx = Arc::new(effect_tx);
        let effect_rx_for_handle = effect_tx.subscribe();
        let (exit, _exit_rx) = NockAppExit::new();
        let handle = NockAppHandle {
            io_sender: action_tx,
            effect_sender: effect_tx.clone(),
            effect_receiver: Mutex::new(effect_rx_for_handle),
            metrics: METRICS.clone(),
            exit,
        };

        // Drain the action channel; we never poke/peek in this test.
        let _action_drainer = tokio::spawn(async move {
            while let Some(_action) = action_rx.recv().await {
                // intentionally ignored
            }
        });

        // ── 3. Spawn the server on the discovered port.
        // No bearer tokens in this test: opt out of private gRPC auth explicitly.
        let server = PrivateNockAppGrpcServer::new(handle).with_allow_unauthenticated(true);
        let server_handle = tokio::spawn(async move { server.serve(addr).await });

        // Give the server a tiny moment to come up.
        tokio::time::sleep(Duration::from_millis(100)).await;

        // A miner enables mining immediately after this RPC returns. The first
        // candidate emitted by that poke must reach the new subscriber.
        let mut client = PrivateNockAppGrpcClient::connect(server_url.clone())
            .await
            .expect("client connect");
        for candidate in 0..32u64 {
            let mut stream = client
                .watch_effects(1, vec![b"mine".to_vec()])
                .await
                .expect("watch_effects subscribe");
            let mut slab = NounSlab::new();
            let head = D(tas!(b"mine"));
            let root = T(&mut slab, &[head, D(candidate)]);
            slab.set_root(root);
            effect_tx.send(slab).expect("publish first mine effect");

            let received = tokio::time::timeout(Duration::from_secs(2), stream.next())
                .await
                .expect("first stream.next within timeout")
                .expect("first stream not closed")
                .expect("first client received slab");
            let space = received.noun_space();
            let received_noun = unsafe { *received.root() };
            let cell = received_noun
                .in_space(&space)
                .as_cell()
                .expect("first effect is a cell");
            assert!(cell.head().eq_bytes("mine"));
            assert_eq!(
                cell.tail()
                    .as_atom()
                    .expect("first payload atom")
                    .as_u64()
                    .expect("first payload fits u64"),
                candidate
            );
        }

        let mut stream = client
            .watch_effects(1, vec![b"mine".to_vec()])
            .await
            .expect("watch_effects subscribe");

        // ── 5. Push a `[%mine 42]` effect → client should receive.
        {
            let mut slab = NounSlab::new();
            let head = D(tas!(b"mine"));
            let root = T(&mut slab, &[head, D(42)]);
            slab.set_root(root);
            effect_tx.send(slab).expect("publish mine effect");
        }
        let received = tokio::time::timeout(Duration::from_secs(2), stream.next())
            .await
            .expect("stream.next within timeout")
            .expect("stream not closed")
            .expect("client received slab");
        let space = received.noun_space();
        let received_noun = unsafe { *received.root() };
        let cell = received_noun
            .in_space(&space)
            .as_cell()
            .expect("effect is a cell");
        assert!(cell.head().eq_bytes("mine"));
        assert_eq!(
            cell.tail()
                .as_atom()
                .expect("payload atom")
                .as_u64()
                .expect("u64"),
            42
        );

        // ── 6. Push a `[%irrelvnt 99]` effect (8-char tas! limit) → client
        // must NOT receive.
        {
            let mut slab = NounSlab::new();
            let head = D(tas!(b"irrelvnt"));
            let root = T(&mut slab, &[head, D(99)]);
            slab.set_root(root);
            effect_tx.send(slab).expect("publish irrelevant effect");
        }
        let race = tokio::time::timeout(Duration::from_millis(200), stream.next()).await;
        assert!(
            race.is_err(),
            "expected no message for filtered-out effect, got one"
        );

        // ── 7. Push another `[%mine 7]` effect → client should receive again.
        {
            let mut slab = NounSlab::new();
            let head = D(tas!(b"mine"));
            let root = T(&mut slab, &[head, D(7)]);
            slab.set_root(root);
            effect_tx.send(slab).expect("publish mine effect 2");
        }
        let received = tokio::time::timeout(Duration::from_secs(2), stream.next())
            .await
            .expect("stream.next within timeout")
            .expect("stream not closed")
            .expect("client received slab 2");
        let space = received.noun_space();
        let received_noun = unsafe { *received.root() };
        let cell = received_noun
            .in_space(&space)
            .as_cell()
            .expect("effect is a cell");
        assert!(cell.head().eq_bytes("mine"));
        assert_eq!(
            cell.tail()
                .as_atom()
                .expect("payload atom")
                .as_u64()
                .expect("u64"),
            7
        );

        const LARGE_EFFECT_BYTES: usize = 5 * 1024 * 1024;
        let payload = vec![0xab; LARGE_EFFECT_BYTES];
        let mut slab = NounSlab::new();
        let head = D(tas!(b"mine"));
        let payload_atom = unsafe {
            let mut atom = IndirectAtom::new_raw_bytes(&mut slab, payload.len(), payload.as_ptr());
            let space = slab.noun_space();
            atom.normalize_as_atom(&space).as_noun()
        };
        let root = T(&mut slab, &[head, payload_atom]);
        slab.set_root(root);
        effect_tx.send(slab).expect("publish large mine effect");

        let received = tokio::time::timeout(Duration::from_secs(5), stream.next())
            .await
            .expect("large stream.next within timeout")
            .expect("large stream not closed")
            .expect("client received large slab");
        let space = received.noun_space();
        let received_noun = unsafe { *received.root() };
        let cell = received_noun
            .in_space(&space)
            .as_cell()
            .expect("large effect is a cell");
        assert!(cell.head().eq_bytes("mine"));
        assert_eq!(
            cell.tail()
                .as_atom()
                .expect("large payload atom")
                .bit_size(),
            LARGE_EFFECT_BYTES * 8
        );

        // ── 8. Tear down.
        drop(stream);
        drop(client);
        server_handle.abort();
        let _ = server_handle.await;
    }

    #[tokio::test]
    async fn watch_effects_lag_ends_stream_with_error() {
        use std::net::{SocketAddr, TcpListener};
        use std::sync::{Arc, LazyLock};
        use std::time::Duration;

        use futures::StreamExt;
        use nockapp::driver::{IOAction, NockAppHandle};
        use nockapp::noun::slab::NounSlab;
        use nockapp::NockAppExit;
        use nockvm::noun::{D, T};
        use nockvm_macros::tas;
        use tokio::sync::{broadcast, mpsc, Mutex};

        use crate::services::private_nockapp::client::PrivateNockAppGrpcClient;
        use crate::services::private_nockapp::server::PrivateNockAppGrpcServer;

        static METRICS: LazyLock<Arc<nockapp::nockapp::metrics::NockAppMetrics>> =
            LazyLock::new(|| {
                Arc::new(
                    nockapp::nockapp::metrics::NockAppMetrics::register(
                        gnort::global_metrics_registry(),
                    )
                    .expect("register NockAppMetrics"),
                )
            });

        let listener = TcpListener::bind("127.0.0.1:0").expect("bind ephemeral");
        let addr: SocketAddr = listener.local_addr().expect("local_addr");
        drop(listener);
        let server_url = format!("http://{addr}");

        let (action_tx, mut action_rx) = mpsc::channel::<IOAction>(64);
        let (effect_tx, _effect_seed_rx) = broadcast::channel::<NounSlab>(8);
        let effect_tx = Arc::new(effect_tx);
        let effect_rx_for_handle = effect_tx.subscribe();
        let (exit, _exit_rx) = NockAppExit::new();
        let handle = NockAppHandle {
            io_sender: action_tx,
            effect_sender: effect_tx.clone(),
            effect_receiver: Mutex::new(effect_rx_for_handle),
            metrics: METRICS.clone(),
            exit,
        };
        let _action_drainer =
            tokio::spawn(async move { while action_rx.recv().await.is_some() {} });

        // No bearer tokens in this test: opt out of private gRPC auth explicitly.
        let server = PrivateNockAppGrpcServer::new(handle).with_allow_unauthenticated(true);
        let server_handle = tokio::spawn(async move { server.serve(addr).await });
        tokio::time::sleep(Duration::from_millis(100)).await;

        let mut client = PrivateNockAppGrpcClient::connect(server_url)
            .await
            .expect("client connect");
        let mut stream = client
            .watch_effects(1, vec![b"mine".to_vec()])
            .await
            .expect("watch_effects subscribe");
        tokio::time::sleep(Duration::from_millis(50)).await;

        for i in 0..256u64 {
            let mut slab = NounSlab::new();
            let root = T(&mut slab, &[D(tas!(b"mine")), D(i)]);
            slab.set_root(root);
            effect_tx.send(slab).expect("publish mine effect");
        }

        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        loop {
            assert!(
                std::time::Instant::now() < deadline,
                "lagged WatchEffects stream did not report an error"
            );
            match tokio::time::timeout(Duration::from_secs(1), stream.next())
                .await
                .expect("stream.next within timeout")
            {
                Some(Ok(_)) => continue,
                Some(Err(e)) => {
                    let msg = e.to_string();
                    assert!(
                        msg.contains("WatchEffects stream error") && msg.contains("lagged"),
                        "unexpected stream error: {msg}"
                    );
                    break;
                }
                None => panic!("lagged WatchEffects stream closed without an error"),
            }
        }

        drop(stream);
        drop(client);
        server_handle.abort();
        let _ = server_handle.await;
    }

    #[tokio::test]
    async fn poke_response_preserves_kernel_nack_error_status() {
        use std::net::{SocketAddr, TcpListener};
        use std::sync::{Arc, LazyLock};
        use std::time::Duration;

        use nockapp::driver::{IOAction, NockAppHandle, PokeResult};
        use nockapp::noun::slab::NounSlab;
        use nockapp::NockAppExit;
        use nockvm::noun::D;
        use tokio::sync::{broadcast, mpsc, Mutex};

        use crate::pb::common::v1::{ErrorCode, Wire};
        use crate::services::private_nockapp::client::{
            PokeResponseResult, PrivateNockAppGrpcClient,
        };
        use crate::services::private_nockapp::server::PrivateNockAppGrpcServer;

        static METRICS: LazyLock<Arc<nockapp::nockapp::metrics::NockAppMetrics>> =
            LazyLock::new(|| {
                Arc::new(
                    nockapp::nockapp::metrics::NockAppMetrics::register(
                        gnort::global_metrics_registry(),
                    )
                    .expect("register NockAppMetrics"),
                )
            });

        let listener = TcpListener::bind("127.0.0.1:0").expect("bind ephemeral");
        let addr: SocketAddr = listener.local_addr().expect("local_addr");
        drop(listener);
        let server_url = format!("http://{addr}");

        let (action_tx, mut action_rx) = mpsc::channel::<IOAction>(64);
        let (effect_tx, effect_rx_for_handle) = broadcast::channel::<NounSlab>(64);
        let (exit, _exit_rx) = NockAppExit::new();
        let handle = NockAppHandle {
            io_sender: action_tx,
            effect_sender: Arc::new(effect_tx),
            effect_receiver: Mutex::new(effect_rx_for_handle),
            metrics: METRICS.clone(),
            exit,
        };

        let action_handler = tokio::spawn(async move {
            match action_rx.recv().await.expect("poke action") {
                IOAction::Poke { ack_channel, .. } => {
                    ack_channel.send(PokeResult::Nack).expect("send nack");
                }
                IOAction::Peek { .. } => panic!("unexpected peek"),
            }
        });

        // No bearer tokens in this test: opt out of private gRPC auth explicitly.
        let server = PrivateNockAppGrpcServer::new(handle).with_allow_unauthenticated(true);
        let server_handle = tokio::spawn(async move { server.serve(addr).await });
        tokio::time::sleep(Duration::from_millis(100)).await;

        let mut slab: NounSlab<nockapp::noun::slab::NockJammer> = NounSlab::new();
        slab.set_root(D(42));
        let payload = slab.jam().to_vec();
        let wire = Wire {
            source: "grpc".to_string(),
            version: 1,
            tags: vec![],
        };

        let mut client = PrivateNockAppGrpcClient::connect(server_url)
            .await
            .expect("client connect");
        let response = client
            .poke_response(1, wire, payload)
            .await
            .expect("poke response");

        match response {
            PokeResponseResult::Error(error) => {
                assert_eq!(error.code, ErrorCode::PokeFailed as i32);
                assert!(error.message.contains("Poke operation failed"));
            }
            other => panic!("expected preserved poke error status, got {other:?}"),
        }

        action_handler.await.expect("action handler");
        server_handle.abort();
        let _ = server_handle.await;
    }

    #[tokio::test]
    async fn miner_credential_is_restricted_over_real_grpc() {
        use std::net::{SocketAddr, TcpListener};
        use std::sync::{Arc, LazyLock};
        use std::time::Duration;

        use nockapp::driver::{IOAction, NockAppHandle, PokeResult};
        use nockapp::noun::slab::NounSlab;
        use nockapp::noun::AtomExt;
        use nockapp::NockAppExit;
        use nockvm::noun::{Atom, D, T};
        use nockvm_macros::tas;
        use tokio::sync::{broadcast, mpsc, Mutex};
        use tonic::{Code, Request};

        use crate::pb::common::v1::{wire_tag, Wire, WireTag};
        use crate::pb::private::v1::nock_app_service_client::NockAppServiceClient;
        use crate::pb::private::v1::{
            poke_response, PeekRequest, PokeRequest, WatchEffectsRequest,
        };
        use crate::services::private_nockapp::server::{
            PrivateGrpcServerConfig, PrivateNockAppGrpcServer,
        };

        fn with_token<T>(body: T, token: &str) -> Request<T> {
            let mut request = Request::new(body);
            request.metadata_mut().insert(
                "x-nockchain-private-token",
                token.parse().expect("metadata token"),
            );
            request
        }

        static METRICS: LazyLock<Arc<nockapp::nockapp::metrics::NockAppMetrics>> =
            LazyLock::new(|| {
                Arc::new(
                    nockapp::nockapp::metrics::NockAppMetrics::register(
                        gnort::global_metrics_registry(),
                    )
                    .expect("register metrics"),
                )
            });

        let listener = TcpListener::bind("127.0.0.1:0").expect("bind ephemeral");
        let addr: SocketAddr = listener.local_addr().expect("local address");
        drop(listener);
        let (action_tx, mut action_rx) = mpsc::channel::<IOAction>(4);
        let (effect_tx, effect_rx) = broadcast::channel::<NounSlab>(4);
        let (exit, _exit_rx) = NockAppExit::new();
        let handle = NockAppHandle {
            io_sender: action_tx,
            effect_sender: Arc::new(effect_tx),
            effect_receiver: Mutex::new(effect_rx),
            metrics: METRICS.clone(),
            exit,
        };
        let operator = "0123456789abcdef0123456789abcdef";
        let miner = "abcdef0123456789abcdef0123456789";
        let config = PrivateGrpcServerConfig::new(
            addr,
            Some(operator.to_string()),
            Some(miner.to_string()),
            false,
        )
        .expect("validated role configuration");
        let server = PrivateNockAppGrpcServer::new(handle).with_config(config);
        let server_handle = tokio::spawn(async move { server.serve(addr).await });
        tokio::time::sleep(Duration::from_millis(100)).await;

        let mut client = NockAppServiceClient::connect(format!("http://{addr}"))
            .await
            .expect("connect to private gRPC");
        let no_token = client
            .peek(Request::new(PeekRequest {
                pid: 1,
                path: vec![],
            }))
            .await
            .expect_err("missing token must be rejected");
        assert_eq!(no_token.code(), Code::Unauthenticated);

        let peek = client
            .peek(with_token(
                PeekRequest {
                    pid: 1,
                    path: vec![],
                },
                miner,
            ))
            .await
            .expect_err("miner cannot Peek");
        assert_eq!(peek.code(), Code::PermissionDenied);
        let watch = client
            .watch_effects(with_token(
                WatchEffectsRequest {
                    pid: 1,
                    head_filter: vec![],
                },
                miner,
            ))
            .await
            .expect_err("miner cannot watch unfiltered effects");
        assert_eq!(watch.code(), Code::PermissionDenied);
        let poke = client
            .poke(with_token(
                PokeRequest {
                    pid: 1,
                    wire: Some(Wire {
                        source: "grpc".to_string(),
                        version: 1,
                        tags: vec![],
                    }),
                    payload: vec![],
                },
                miner,
            ))
            .await
            .expect_err("miner cannot Poke an arbitrary wire");
        assert_eq!(poke.code(), Code::PermissionDenied);

        let spoofed_libp2p = client
            .poke(with_token(
                PokeRequest {
                    pid: 1,
                    wire: Some(Wire {
                        source: "libp2p".to_string(),
                        version: 0,
                        tags: vec![
                            WireTag {
                                value: Some(wire_tag::Value::Text("gossip".to_string())),
                            },
                            WireTag {
                                value: Some(wire_tag::Value::Text("peer-id".to_string())),
                            },
                            WireTag {
                                value: Some(wire_tag::Value::Text("victim-peer".to_string())),
                            },
                        ],
                    }),
                    payload: vec![],
                },
                operator,
            ))
            .await
            .expect_err("operator gRPC must not spoof internal libp2p driver wire");
        assert_eq!(spoofed_libp2p.code(), Code::PermissionDenied);

        // Trailing or embedded NUL bytes in wire.source / WireTag::Text must
        // be rejected before reaching the kernel because Nock cords strip
        // trailing zero bytes (making `"libp2p\0"` encode identically to
        // `"libp2p"`).
        let nul_spoof_resp = client
            .poke(with_token(
                PokeRequest {
                    pid: 1,
                    wire: Some(Wire {
                        source: "libp2p\0".to_string(),
                        version: 0,
                        tags: vec![
                            WireTag {
                                value: Some(wire_tag::Value::Text("gossip".to_string())),
                            },
                            WireTag {
                                value: Some(wire_tag::Value::Text("peer-id".to_string())),
                            },
                            WireTag {
                                value: Some(wire_tag::Value::Text("victim-peer".to_string())),
                            },
                        ],
                    }),
                    payload: vec![],
                },
                operator,
            ))
            .await
            .expect("invalid wire returns structured PokeResponse error")
            .into_inner();
        assert!(
            matches!(nul_spoof_resp.result, Some(poke_response::Result::Error(_))),
            "trailing-NUL libp2p wire source must be rejected, got: {nul_spoof_resp:?}"
        );

        let nul_tag_resp = client
            .poke(with_token(
                PokeRequest {
                    pid: 1,
                    wire: Some(Wire {
                        source: "grpc".to_string(),
                        version: 1,
                        tags: vec![WireTag {
                            value: Some(wire_tag::Value::Text("gossip\0".to_string())),
                        }],
                    }),
                    payload: vec![],
                },
                operator,
            ))
            .await
            .expect("invalid wire tag returns structured PokeResponse error")
            .into_inner();
        assert!(
            matches!(nul_tag_resp.result, Some(poke_response::Result::Error(_))),
            "trailing-NUL wire tag must be rejected, got: {nul_tag_resp:?}"
        );

        let allowed = client
            .watch_effects(with_token(
                WatchEffectsRequest {
                    pid: 1,
                    head_filter: vec![b"mine-ai".to_vec()],
                },
                miner,
            ))
            .await
            .expect("miner may watch AI mining candidates");
        drop(allowed);
        let allowed_zk = client
            .watch_effects(with_token(
                WatchEffectsRequest {
                    pid: 1,
                    head_filter: vec![b"mine-zk".to_vec()],
                },
                miner,
            ))
            .await
            .expect("miner may watch ZK mining candidates");
        drop(allowed_zk);
        assert!(
            action_rx.try_recv().is_err(),
            "denied calls reached the kernel"
        );

        let action_handler = tokio::spawn(async move {
            for expected_source in ["ai-pow-miner", "zk-pow-miner"] {
                match action_rx
                    .recv()
                    .await
                    .expect("allowed mined proof should reach node")
                {
                    IOAction::Poke {
                        wire, ack_channel, ..
                    } => {
                        assert_eq!(wire.source.as_ref(), expected_source);
                        ack_channel.send(PokeResult::Ack).expect("ack mined proof");
                    }
                    IOAction::Peek { .. } => panic!("miner must never Peek"),
                }
            }
        });
        for (source, kind) in [("ai-pow-miner", "ai-pow"), ("zk-pow-miner", "dumb-zkpow")] {
            let mut slab: NounSlab<nockapp::noun::slab::NockJammer> = NounSlab::new();
            let kind = <Atom as AtomExt>::from_value(&mut slab, kind)
                .expect("mined kind atom")
                .as_noun();
            let command = T(
                &mut slab,
                &[D(tas!(b"command")), D(tas!(b"pow")), kind, D(0)],
            );
            slab.set_root(command);
            let response = client
                .poke(with_token(
                    PokeRequest {
                        pid: 1,
                        wire: Some(Wire {
                            source: source.to_string(),
                            version: 1,
                            tags: vec![WireTag {
                                value: Some(wire_tag::Value::Text("mined".to_string())),
                            }],
                        }),
                        payload: slab.jam().to_vec(),
                    },
                    miner,
                ))
                .await
                .expect("restricted miner proof should reach node");
            assert!(matches!(
                response.into_inner().result,
                Some(poke_response::Result::Acknowledged(true))
            ));
        }
        action_handler.await.expect("proof action handler");
        server_handle.abort();
        let _ = server_handle.await;
    }

    fn make_handle() -> (
        nockapp::driver::NockAppHandle,
        tokio::sync::mpsc::Receiver<nockapp::driver::IOAction>,
    ) {
        use std::sync::{Arc, LazyLock};

        use nockapp::driver::{IOAction, NockAppHandle};
        use nockapp::noun::slab::NounSlab;
        use nockapp::NockAppExit;
        use tokio::sync::{broadcast, mpsc, Mutex};

        static METRICS: LazyLock<Arc<nockapp::nockapp::metrics::NockAppMetrics>> =
            LazyLock::new(|| {
                Arc::new(
                    nockapp::nockapp::metrics::NockAppMetrics::register(
                        gnort::global_metrics_registry(),
                    )
                    .expect("register metrics"),
                )
            });

        let (action_tx, action_rx) = mpsc::channel::<IOAction>(4);
        let (effect_tx, effect_rx) = broadcast::channel::<NounSlab>(4);
        let (exit, _exit_rx) = NockAppExit::new();
        let handle = NockAppHandle {
            io_sender: action_tx,
            effect_sender: Arc::new(effect_tx),
            effect_receiver: Mutex::new(effect_rx),
            metrics: METRICS.clone(),
            exit,
        };
        (handle, action_rx)
    }

    #[tokio::test]
    async fn bridge_reader_streams_one_balance_snapshot_over_grpc() {
        use futures::{stream, TryStreamExt};
        use nockapp::driver::IOAction;
        use nockapp::noun::slab::NounSlab;
        use nockchain_types::tx_engine::v1::Note;
        use noun_serde::NounEncode;
        use tokio::net::TcpListener;
        use tonic::transport::Server;

        use crate::pb::private::v1::nock_app_service_server::NockAppServiceServer;
        use crate::private_nockapp::{
            PrivateGrpcServerConfig, PrivateNockAppGrpcClient, PrivateNockAppGrpcServer,
        };
        use crate::public_nockchain::v2::fixtures::{make_balance_update, make_hash};

        let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
        let addr = listener.local_addr().expect("local address");
        let incoming = stream::unfold(listener, |listener| async {
            let socket = listener.accept().await.map(|(socket, _)| socket);
            Some((socket, listener))
        });
        let reader = "fedcba9876543210fedcba9876543210";
        let config = PrivateGrpcServerConfig::new(
            addr,
            Some("0123456789abcdef0123456789abcdef".into()),
            None,
            false,
        )
        .expect("operator")
        .with_bridge_reader(Some(reader.into()))
        .expect("reader");
        let (handle, mut actions) = make_handle();
        let server = PrivateNockAppGrpcServer::new(handle).with_config(config);
        let task = tokio::spawn(
            Server::builder()
                .add_service(NockAppServiceServer::new(server))
                .serve_with_incoming(incoming),
        );
        let mut client = PrivateNockAppGrpcClient::connect_with_auth_token(
            format!("http://{addr}"),
            Some(reader),
        )
        .await
        .expect("connect");
        let selector = make_hash(42);
        let first_name = selector.to_base58();
        for count in [0, 257] {
            let (mut balance, _) = make_balance_update(count);
            for (name, note) in &mut balance.notes.0 {
                name.first = selector.clone();
                let Note::V1(note) = note else {
                    panic!("expected V1")
                };
                note.name = name.clone();
            }
            let mut response = NounSlab::new();
            let root = Some(Some(balance.clone())).to_noun(&mut response);
            response.set_root(root);
            let reply = async {
                let Some(IOAction::Peek {
                    path,
                    result_channel,
                }) = actions.recv().await
                else {
                    panic!("expected balance peek");
                };
                let mut expected: NounSlab = NounSlab::new();
                let root = vec!["balance-by-first-name".to_string(), first_name.clone()]
                    .to_noun(&mut expected);
                expected.set_root(root);
                assert_eq!(path.jam(), expected.jam());
                assert!(result_channel.send(Some(response)).is_ok());
            };
            let read = async {
                client
                    .balance_by_first_name(&first_name)
                    .await
                    .expect("request")
                    .try_collect::<Vec<_>>()
                    .await
                    .expect("read all pages")
            };
            let (_, pages) = tokio::time::timeout(
                std::time::Duration::from_secs(5),
                futures::future::join(reply, read),
            )
            .await
            .expect("one peek per stream");
            if count == 0 {
                assert_eq!(pages.len(), 1);
            } else {
                assert!(pages.len() > 1);
            }
            let mut notes = Vec::new();
            for page in pages {
                assert_eq!(page.height, balance.height);
                assert_eq!(page.block_id, balance.block_id);
                notes.extend(page.notes.0);
            }
            notes.sort_by_key(|(name, _)| name.last.to_array());
            balance
                .notes
                .0
                .sort_by_key(|(name, _)| name.last.to_array());
            assert_eq!(notes, balance.notes.0);
        }
        task.abort();
        let _ = task.await;
    }

    #[tokio::test]
    async fn private_server_without_operator_token_requires_explicit_opt_out() {
        use std::net::{SocketAddr, TcpListener};
        use std::time::Duration;

        use tonic::{Code, Request};

        use crate::pb::private::v1::nock_app_service_client::NockAppServiceClient;
        use crate::pb::private::v1::WatchEffectsRequest;
        use crate::services::private_nockapp::server::{
            PrivateGrpcServerConfig, PrivateNockAppGrpcServer,
        };

        fn free_loopback_addr() -> SocketAddr {
            let listener = TcpListener::bind("127.0.0.1:0").expect("bind ephemeral");
            let addr = listener.local_addr().expect("local address");
            drop(listener);
            addr
        }

        // 1. No tokens and no opt-out: `serve` refuses before binding.
        let (handle, _action_rx) = make_handle();
        let addr = free_loopback_addr();
        let err = PrivateNockAppGrpcServer::new(handle)
            .serve(addr)
            .await
            .expect_err("tokenless private server must not start without the opt-out");
        let message = err.to_string();
        assert!(
            message.contains("NOCKCHAIN_PRIVATE_GRPC_AUTH_TOKEN"),
            "{message}"
        );
        assert!(
            message.contains("--allow-unauthenticated-private-grpc"),
            "{message}"
        );
        assert!(
            TcpListener::bind(addr).is_ok(),
            "refused server must not hold the listener"
        );

        // 2. No tokens with the explicit opt-out: the server starts and a
        //    tokenless caller is served.
        let (handle, _action_rx_open) = make_handle();
        let addr = free_loopback_addr();
        let config = PrivateGrpcServerConfig::new(addr, None, None, true)
            .expect("explicit loopback development opt-out");
        let server = PrivateNockAppGrpcServer::new(handle).with_config(config);
        let open_server = tokio::spawn(async move { server.serve(addr).await });
        tokio::time::sleep(Duration::from_millis(100)).await;
        let mut client = NockAppServiceClient::connect(format!("http://{addr}"))
            .await
            .expect("connect to opted-out private gRPC");
        let stream = client
            .watch_effects(Request::new(WatchEffectsRequest {
                pid: 1,
                head_filter: vec![],
            }))
            .await
            .expect("opted-out server serves a tokenless caller");
        drop(stream);
        open_server.abort();
        let _ = open_server.await;

        // 3. An operator token with the opt-out set: the token still applies.
        let (handle, _action_rx_token) = make_handle();
        let addr = free_loopback_addr();
        let config = PrivateGrpcServerConfig::new(
            addr,
            Some("0123456789abcdef0123456789abcdef".to_string()),
            None,
            true,
        )
        .expect("token configuration remains authenticated with opt-out");
        let server = PrivateNockAppGrpcServer::new(handle).with_config(config);
        let token_server = tokio::spawn(async move { server.serve(addr).await });
        tokio::time::sleep(Duration::from_millis(100)).await;
        let mut client = NockAppServiceClient::connect(format!("http://{addr}"))
            .await
            .expect("connect to token-protected private gRPC");
        let denied = client
            .watch_effects(Request::new(WatchEffectsRequest {
                pid: 1,
                head_filter: vec![],
            }))
            .await
            .expect_err("opt-out must not bypass a configured operator token");
        assert_eq!(denied.code(), Code::Unauthenticated);
        token_server.abort();
        let _ = token_server.await;
    }

    #[test]
    fn cue_private_payload_bounds_depth_and_diamond_dags() {
        use nockapp::noun::slab::{CueError, NockJammer, NounSlab};
        use nockvm::noun::{Cell, D, T};

        use crate::services::private_nockapp::{
            cue_private_payload, PRIVATE_CUE_MAX_DEPTH, PRIVATE_CUE_MAX_LOGICAL_NODES,
        };

        // 1. Depth-40 diamond DAG: ~121 encoded positions and depth 40, but 2^41 - 1 logical nodes.
        let mut dag_src: NounSlab<NockJammer> = NounSlab::new();
        let mut node = D(0);
        for _ in 0..40 {
            node = Cell::new(&mut dag_src, node, node).as_noun();
        }
        dag_src.set_root(node);
        let dag_jam = dag_src.jam();

        let mut dst = NounSlab::new();
        let err = cue_private_payload(&mut dst, &dag_jam)
            .expect_err("diamond DAG jam bomb must exceed PRIVATE_CUE_MAX_LOGICAL_NODES");
        assert!(matches!(
            err,
            CueError::LogicalNodeLimitExceeded {
                max_logical_nodes: PRIVATE_CUE_MAX_LOGICAL_NODES
            }
        ));

        // 2. Depth strictly exceeding PRIVATE_CUE_MAX_DEPTH must fail cleanly.
        let mut deep_src: NounSlab<NockJammer> = NounSlab::new();
        let mut deep = D(0);
        for _ in 0..=PRIVATE_CUE_MAX_DEPTH {
            deep = Cell::new(&mut deep_src, D(0), deep).as_noun();
        }
        deep_src.set_root(deep);
        let deep_jam = deep_src.jam();

        let mut deep_dst = NounSlab::new();
        let err = cue_private_payload(&mut deep_dst, &deep_jam)
            .expect_err("depth above PRIVATE_CUE_MAX_DEPTH must fail");
        assert!(matches!(
            err,
            CueError::DepthLimitExceeded {
                max_depth: PRIVATE_CUE_MAX_DEPTH
            }
        ));

        // 3. Legitimate deep payload (e.g. depth 5_000) decodes cleanly.
        let mut ok_src: NounSlab<NockJammer> = NounSlab::new();
        let mut ok_node = D(0);
        for _ in 0..5_000 {
            ok_node = Cell::new(&mut ok_src, D(1), ok_node).as_noun();
        }
        let ok_root = T(&mut ok_src, &[D(42), ok_node]);
        ok_src.set_root(ok_root);
        let ok_jam = ok_src.jam();

        let mut ok_dst = NounSlab::new();
        cue_private_payload(&mut ok_dst, &ok_jam)
            .expect("legitimate deep payload must decode within private cue bounds");
    }

    #[tokio::test]
    async fn private_peek_and_poke_reject_diamond_dag_jam_bombs_before_dispatch() {
        use std::net::{SocketAddr, TcpListener};
        use std::sync::{Arc, LazyLock};
        use std::time::Duration;

        use futures::StreamExt;
        use nockapp::driver::{IOAction, NockAppHandle};
        use nockapp::noun::slab::{NockJammer, NounSlab};
        use nockapp::noun::AtomExt;
        use nockapp::NockAppExit;
        use nockvm::noun::{Atom, Cell, D, T};
        use nockvm_macros::tas;
        use tokio::sync::{broadcast, mpsc, Mutex};
        use tonic::Request;

        use crate::pb::common::v1::{wire_tag, ErrorCode, Wire, WireTag};
        use crate::pb::private::v1::nock_app_service_client::NockAppServiceClient;
        use crate::pb::private::v1::{peek_response, poke_response, PeekRequest, PokeRequest};
        use crate::services::private_nockapp::client::PrivateNockAppGrpcClient;
        use crate::services::private_nockapp::server::{
            PrivateGrpcServerConfig, PrivateNockAppGrpcServer,
        };

        fn with_token<T>(body: T, token: &str) -> Request<T> {
            let mut request = Request::new(body);
            request.metadata_mut().insert(
                "x-nockchain-private-token",
                token.parse().expect("metadata token"),
            );
            request
        }

        fn build_diamond_dag_jam(depth: usize) -> Vec<u8> {
            let mut slab: NounSlab<NockJammer> = NounSlab::new();
            let mut node = D(0);
            for _ in 0..depth {
                node = Cell::new(&mut slab, node, node).as_noun();
            }
            slab.set_root(node);
            slab.jam().to_vec()
        }

        fn build_miner_wrapped_dag_jam(depth: usize) -> Vec<u8> {
            let mut slab: NounSlab<NockJammer> = NounSlab::new();
            let mut dag = D(0);
            for _ in 0..depth {
                dag = Cell::new(&mut slab, dag, dag).as_noun();
            }
            let kind = <Atom as AtomExt>::from_value(&mut slab, "ai-pow")
                .expect("ai-pow atom")
                .as_noun();
            let wrapped = T(
                &mut slab,
                &[D(tas!(b"command")), D(tas!(b"pow")), kind, dag],
            );
            slab.set_root(wrapped);
            slab.jam().to_vec()
        }

        static METRICS: LazyLock<Arc<nockapp::nockapp::metrics::NockAppMetrics>> =
            LazyLock::new(|| {
                Arc::new(
                    nockapp::nockapp::metrics::NockAppMetrics::register(
                        gnort::global_metrics_registry(),
                    )
                    .expect("register metrics"),
                )
            });

        let listener = TcpListener::bind("127.0.0.1:0").expect("bind ephemeral");
        let addr: SocketAddr = listener.local_addr().expect("local address");
        drop(listener);
        let (action_tx, mut action_rx) = mpsc::channel::<IOAction>(8);
        let (effect_tx, effect_rx) = broadcast::channel::<NounSlab>(8);
        let effect_tx = Arc::new(effect_tx);
        let (exit, _exit_rx) = NockAppExit::new();
        let handle = NockAppHandle {
            io_sender: action_tx,
            effect_sender: effect_tx.clone(),
            effect_receiver: Mutex::new(effect_rx),
            metrics: METRICS.clone(),
            exit,
        };

        let operator = "0123456789abcdef0123456789abcdef";
        let miner = "abcdef0123456789abcdef0123456789";
        let config = PrivateGrpcServerConfig::new(
            addr,
            Some(operator.to_string()),
            Some(miner.to_string()),
            false,
        )
        .expect("validated role configuration");
        let server = PrivateNockAppGrpcServer::new(handle).with_config(config);
        let server_handle = tokio::spawn(async move { server.serve(addr).await });
        tokio::time::sleep(Duration::from_millis(100)).await;

        let mut client = NockAppServiceClient::connect(format!("http://{addr}"))
            .await
            .expect("connect to private gRPC");
        let dag_jam = build_diamond_dag_jam(40);

        // 1. Operator Peek with diamond-DAG jam bomb returns structured Serialization error.
        let peek_resp = client
            .peek(with_token(
                PeekRequest {
                    pid: 1,
                    path: dag_jam.clone(),
                },
                operator,
            ))
            .await
            .expect("peek returns structured error response")
            .into_inner();
        match peek_resp.result {
            Some(peek_response::Result::Error(err)) => {
                assert_eq!(err.code, ErrorCode::InternalError as i32);
                assert!(
                    err.message.contains("LogicalNodeLimitExceeded"),
                    "unexpected peek error: {}",
                    err.message
                );
            }
            other => panic!("expected peek Serialization error, got {other:?}"),
        }

        // 2. Operator Poke with diamond-DAG jam bomb returns structured Serialization error.
        let op_poke_resp = client
            .poke(with_token(
                PokeRequest {
                    pid: 1,
                    wire: Some(Wire {
                        source: "grpc".to_string(),
                        version: 1,
                        tags: vec![],
                    }),
                    payload: dag_jam.clone(),
                },
                operator,
            ))
            .await
            .expect("operator poke returns structured error response")
            .into_inner();
        match op_poke_resp.result {
            Some(poke_response::Result::Error(err)) => {
                assert_eq!(err.code, ErrorCode::InternalError as i32);
                assert!(
                    err.message.contains("LogicalNodeLimitExceeded"),
                    "unexpected operator poke error: {}",
                    err.message
                );
            }
            other => panic!("expected operator poke Serialization error, got {other:?}"),
        }

        // 3. Miner Poke with valid miner wire and diamond-DAG jam bomb (both raw and
        //    miner-command-wrapped) is rejected during cue BEFORE `miner_payload_allowed`.
        let miner_wire = Wire {
            source: "ai-pow-miner".to_string(),
            version: 1,
            tags: vec![WireTag {
                value: Some(wire_tag::Value::Text("mined".to_string())),
            }],
        };
        for payload in [dag_jam, build_miner_wrapped_dag_jam(40)] {
            let miner_poke_resp = client
                .poke(with_token(
                    PokeRequest {
                        pid: 1,
                        wire: Some(miner_wire.clone()),
                        payload,
                    },
                    miner,
                ))
                .await
                .expect("miner poke returns structured error before miner_payload_allowed")
                .into_inner();
            match miner_poke_resp.result {
                Some(poke_response::Result::Error(err)) => {
                    assert_eq!(err.code, ErrorCode::InternalError as i32);
                    assert!(
                        err.message.contains("LogicalNodeLimitExceeded"),
                        "unexpected miner poke error: {}",
                        err.message
                    );
                }
                other => panic!("expected miner poke Serialization error, got {other:?}"),
            }
        }

        // 4. WatchEffects client rejects diamond-DAG effect payload cleanly.
        let mut typed_client = PrivateNockAppGrpcClient::connect_with_auth_token(
            format!("http://{addr}"),
            Some(operator),
        )
        .await
        .expect("typed client connect");
        let mut stream = typed_client
            .watch_effects(1, vec![b"mine".to_vec()])
            .await
            .expect("watch_effects subscribe");
        {
            let mut slab = NounSlab::new();
            let mut dag = D(0);
            for _ in 0..40 {
                dag = Cell::new(&mut slab, dag, dag).as_noun();
            }
            let root = T(&mut slab, &[D(tas!(b"mine")), dag]);
            slab.set_root(root);
            effect_tx.send(slab).expect("publish dag effect");
        }
        let item = tokio::time::timeout(Duration::from_secs(2), stream.next())
            .await
            .expect("stream.next within timeout")
            .expect("stream item");
        let err = item.expect_err("client must reject diamond-DAG WatchEffects payload");
        assert!(
            err.to_string().contains("LogicalNodeLimitExceeded"),
            "unexpected WatchEffects error: {err}"
        );

        assert!(
            action_rx.try_recv().is_err(),
            "rejected DAG bombs must never reach kernel dispatch"
        );

        drop(stream);
        drop(typed_client);
        drop(client);
        server_handle.abort();
        let _ = server_handle.await;
    }
}
