# `nockchain`

`nockchain` is the full-node host and command-line binary. It boots the Nockchain Hoon kernel as a NockApp, installs consensus jets, persists kernel state, and connects the kernel to libp2p, timers, gRPC, metrics, and operator configuration.

## Place in the system

```text
                     nockchain process
  +--------------------------------------------------+
  | Hoon consensus kernel on NockVM                  |
  |   ^        ^              ^                      |
  |   |        |              |                      |
  | libp2p   private/public   timer and persistence  |
  | driver      gRPC          drivers                |
  |                                                  |
  | native STARK, crypto, and mandatory AI verify jets|
  +--------------------------------------------------+
             ^                         ^
       peer network              external miners
```

The Hoon kernel owns chain state and consensus decisions. Rust owns process lifecycle, storage integration, networking, resource controls, and native acceleration. Protocol authority is indexed in [`../../../docs/protocol/README.md`](../../../docs/protocol/README.md); crate code and this README are implementation guidance.

## Maintained invariants

- All external blocks and transactions enter the kernel's normal validation path. Network receipt, gRPC delivery, or miner origin never grants validity.
- Kernel events are processed through the NockApp runtime and their durable state is associated with the ordered event log/checkpoint lifecycle.
- Mainnet constants and fakenet overrides are parsed as complete, internally consistent configurations. Consensus-coupled activation values cannot be independently overridden into contradictory boundaries.
- The node and `roswell` install the same consensus jet registry. A mandatory jet must resolve to the intended Hoon hint and cannot silently fall back to different behavior.
- AI verifier setup is complete and digest-validated before AI verification is available. Local setup faults fail startup or verification loudly rather than changing block acceptance.
- Peer and IP penalties are transport policy. They may limit repeated abuse but do not alter fork choice or make an invalid block valid.
- The private gRPC endpoint is privileged. Public gRPC is enabled only through the explicit API configuration.

## Consensus and cryptographic dependencies

Chain safety depends on deterministic Hoon execution, canonical noun serialization, Nockchain's transaction and block rules, ASERT and accumulated-work fork choice, the Nock ZKVM/STARK verifier, cryptographic jets matching their Hoon specifications, and mandatory AI-PoW verification when that puzzle is active.

Rust process behavior must be deterministic wherever it feeds consensus. Local concerns such as cache residency, peer selection, scheduling, and metrics may vary only when they cannot affect the accepted chain.

The Logos dual-puzzle implementation and its remaining independent cryptographic-review gate are described in [`../../../docs/protocol/upgrades/016-logos.md`](../../../docs/protocol/upgrades/016-logos.md) and the [`ai-pow` audit](../../lib/ai-pow/docs/2026-07-17_DUAL_PUZZLE_CONSENSUS_AUDIT.md).

## Build and run

From the repository root:

```sh
make install-nockchain
nockchain --help
cargo test -p nockchain
```

A changed Hoon kernel must be compiled to its `.jam` before rebuilding this crate; otherwise the binary embeds stale kernel code.

## Operations

Run these examples from the repository root unless a separate data directory is
shown. See the [root setup instructions](../../../README.md#setup) for dependencies
and installation. Before launch, read the [current upgrade requirements](../../../docs/protocol/README.md)
and use a fresh working directory without `.data.nockchain` from testing.

### Mining and keys

```sh
nockchain-wallet keygen
nockchain-wallet export-keys
```

Key generation prints private material and a seed phrase; protect terminal output
and the exported `keys.export`. Restore with `nockchain-wallet import-keys --file
`keys.export`.

Install the standalone ZK-PoW miner with `make install-zk-pow-mine` and set
`MINING_PKH=<v1-base58-address>` in `.env`. Start the node first with
`bash scripts/run_nockchain_node.sh` and wait for initialization to finish,
including verifier setup on first boot. Then run the miner in another terminal:

```sh
bash scripts/run_nockchain_miner.sh
```

The default miner endpoint is the node's private gRPC listener at
`127.0.0.1:5555`. Public gRPC is off by default; if you enable it with
`--bind-public-grpc-addr`, use a separate port. Follow the
[private gRPC deployment guide](../../../docs/AI_POW_CUTOVER.md#private-grpc-operator-and-miner-access)
to configure credentials for both processes. The
[AI-PoW miner](../ai-pow-miner/README.md) runs separately from the ZK-PoW miner.

A pkh is a public-key hash; v1 pkhs use base58. Self-managed miners on the same
node must use the same pkh. To change the self-managed payout, update `.env` and
restart the miners; generate a new key only if you want a new address.
Restricted miners use operator-approved payees. See the
[wallet guide](../nockchain-wallet/README.md) for watch-only identifiers and key
management. Check notes with `nockchain-wallet list-notes-by-address <address>`.

### Local fakenet

Run the fakenet hub and standalone ZK miner from the repository root as shown
below. This example opts out of private gRPC authentication on the hub for
single-user local development only; any local process can then act as operator.
On a shared host, use the [credential setup above](#mining-and-keys) instead.

```sh
mkdir fakenet-hub fakenet-miner
cp .env fakenet-hub/
cp .env fakenet-miner/
(cd fakenet-hub && NOCKCHAIN_ALLOW_UNAUTHENTICATED_PRIVATE_GRPC=1 \
  bash ../scripts/run_nockchain_node_fakenet.sh)
# After the node has finished starting, in a second terminal:
(cd fakenet-miner && bash ../scripts/run_nockchain_miner_fakenet.sh)
```

The hub enables public gRPC on `127.0.0.1:5555` and private gRPC on
`127.0.0.1:5556`; the miner connects to the private listener, not to a P2P
peer. The hub's public port conflicts with a default node's private port, so
stop that node before running this example. Do not reuse fakenet state for mainnet.

### Networking and diagnostics

Open the configured P2P UDP port in the firewall and forward it through NAT when
necessary. Bind to an address available on the host, for example:

```sh
nockchain --bind /ip4/0.0.0.0/udp/<peer-port>/quic-v1
```

If peers do not connect, check the bind address, peer IDs, firewall, NAT/port
forwarding, and logs. An outgoing dial failure can mean an offline peer, a
connection limit, or an IP block; a failed dial or handshake timeout does not
necessarily mean the node has no other connections.

- `new candidate; superseding stale work` in the ZK miner log means the miner received work from the node.
- In `block <id> added to validated blocks at <height>`, the final number is the block height.
- For startup failures, check port availability, `.env`, existing node state, and filesystem permissions. Preserve state before changing it; use the [PMA recovery guide](../../../docs/pma/DURABILITY-OPERATIONS.md).
- For mining failures, check `MINING_PKH`, the miner logs, the private gRPC endpoint and credentials, and available resources.
- For wallet failures, check imported keys, endpoint/socket connectivity, and file permissions.

Set logging with `RUST_LOG`, either in the shell or in `.env` when using the scripts:

```sh
RUST_LOG=info nockchain
RUST_LOG=error nockchain
RUST_LOG=nockchain_libp2p_io=info,nockchain=warn nockchain
```

Levels, most to least verbose: `trace`, `debug`, `info`, `warn`, `error`.
