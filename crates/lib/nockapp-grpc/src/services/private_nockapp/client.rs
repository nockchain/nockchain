use std::time::Duration;

use futures::{Stream, StreamExt};
use nockapp::noun::slab::NounSlab;
use nockchain_types::tx_engine::v1::note::BalanceUpdate;
use tonic::metadata::{Ascii, MetadataValue};
use tonic::transport::{Channel, Endpoint};
use tonic::Request;

use super::server::{
    PRIVATE_GRPC_AUTH_HEADER, PRIVATE_GRPC_AUTH_TOKEN_ENV, PRIVATE_GRPC_BRIDGE_READER_TOKEN_ENV,
    PRIVATE_GRPC_MINER_TOKEN_ENV,
};
use crate::error::{NockAppGrpcError, Result};
use crate::pb::common::v1::{ErrorStatus, Wire};
use crate::pb::private::v1::nock_app_service_client::NockAppServiceClient as PrivateNockAppClient;
use crate::pb::private::v1::*;

#[derive(Clone)]
pub struct PrivateNockAppGrpcClient {
    client: PrivateNockAppClient<Channel>,
    auth_token: Option<MetadataValue<Ascii>>,
}

#[derive(Clone, Debug, PartialEq)]
pub enum PokeResponseResult {
    Acknowledged(bool),
    Error(ErrorStatus),
}

const TCP_KEEPALIVE_INTERVAL: Duration = Duration::from_secs(30);
const HTTP2_KEEPALIVE_INTERVAL: Duration = Duration::from_secs(20);
const HTTP2_KEEPALIVE_TIMEOUT: Duration = Duration::from_secs(10);

impl PrivateNockAppGrpcClient {
    fn parse_auth_token(token: &str) -> Result<MetadataValue<Ascii>> {
        MetadataValue::try_from(token).map_err(|_| {
            NockAppGrpcError::InvalidRequest(
                "private gRPC token contains invalid metadata characters".to_string(),
            )
        })
    }

    fn auth_token_from_env(env_name: &str) -> Result<Option<MetadataValue<Ascii>>> {
        std::env::var(env_name)
            .ok()
            .filter(|token| !token.is_empty())
            .map(|token| Self::parse_auth_token(token.as_str()))
            .transpose()
    }

    fn resolve_bridge_reader_or_operator_auth_token(
        bridge_reader: Option<&str>,
        operator: Option<&str>,
    ) -> Result<Option<MetadataValue<Ascii>>> {
        if let Some(token) = bridge_reader.filter(|token| !token.is_empty()) {
            return Ok(Some(Self::parse_auth_token(token)?));
        }
        operator
            .filter(|token| !token.is_empty())
            .map(Self::parse_auth_token)
            .transpose()
    }

    /// Switch this client to the restricted mining credential. The operator
    /// credential is never sent on subsequent requests from this client.
    pub fn with_miner_auth_token_from_env(mut self) -> Result<Self> {
        self.auth_token = Some(
            Self::auth_token_from_env(PRIVATE_GRPC_MINER_TOKEN_ENV)?.ok_or_else(|| {
                NockAppGrpcError::InvalidRequest(format!(
                    "{PRIVATE_GRPC_MINER_TOKEN_ENV} is required for restricted miner mode"
                ))
            })?,
        );
        Ok(self)
    }

    /// Switch this client to the read-only bridge-reader credential. The operator
    /// credential is never sent on subsequent requests from this client.
    pub fn with_bridge_reader_auth_token_from_env(mut self) -> Result<Self> {
        self.auth_token = Some(
            Self::auth_token_from_env(PRIVATE_GRPC_BRIDGE_READER_TOKEN_ENV)?.ok_or_else(|| {
                NockAppGrpcError::InvalidRequest(format!(
                    "{PRIVATE_GRPC_BRIDGE_READER_TOKEN_ENV} is required for bridge-reader mode"
                ))
            })?,
        );
        Ok(self)
    }

    fn authenticated_request<T>(&self, body: T) -> Request<T> {
        let mut request = Request::new(body);
        if let Some(token) = &self.auth_token {
            request
                .metadata_mut()
                .insert(PRIVATE_GRPC_AUTH_HEADER, token.clone());
        }
        request
    }

    pub async fn connect<T: AsRef<str>>(address: T) -> Result<Self> {
        let client = PrivateNockAppClient::connect(address.as_ref().to_string())
            .await?
            .max_decoding_message_size(16 * 1024 * 1024);
        Ok(Self {
            client,
            auth_token: Self::auth_token_from_env(PRIVATE_GRPC_AUTH_TOKEN_ENV)?,
        })
    }

    /// Connect for read-only bridge peeks, preferring `NOCKCHAIN_PRIVATE_GRPC_BRIDGE_READER_TOKEN`
    /// whenever set so least-privilege deployments never send (or require) the operator token,
    /// while preserving backwards compatibility with `NOCKCHAIN_PRIVATE_GRPC_AUTH_TOKEN` and
    /// unauthenticated loopback development setups.
    pub async fn connect_for_bridge_reader<T: AsRef<str>>(address: T) -> Result<Self> {
        let bridge_reader = std::env::var(PRIVATE_GRPC_BRIDGE_READER_TOKEN_ENV).ok();
        let operator = std::env::var(PRIVATE_GRPC_AUTH_TOKEN_ENV).ok();
        let auth_token = Self::resolve_bridge_reader_or_operator_auth_token(
            bridge_reader.as_deref(),
            operator.as_deref(),
        )?;
        let client = PrivateNockAppClient::connect(address.as_ref().to_string())
            .await?
            .max_decoding_message_size(16 * 1024 * 1024);
        Ok(Self { client, auth_token })
    }

    /// Connect with a caller-scoped operator credential, not process environment.
    /// `None` sends no bearer token and does not inherit an ambient credential.
    pub async fn connect_with_auth_token<T: AsRef<str>>(
        address: T,
        auth_token: Option<&str>,
    ) -> Result<Self> {
        let auth_token = auth_token
            .map(|token| {
                MetadataValue::try_from(token).map_err(|_| {
                    NockAppGrpcError::InvalidRequest(
                        "private gRPC token contains invalid metadata characters".to_string(),
                    )
                })
            })
            .transpose()?;
        let client = PrivateNockAppClient::connect(address.as_ref().to_string())
            .await?
            .max_decoding_message_size(16 * 1024 * 1024);
        Ok(Self { client, auth_token })
    }

    /// Connect with a bounded handshake and transport keepalives suitable for
    /// long-lived effect streams. The original [`Self::connect`] remains for
    /// callers that need tonic's default transport policy.
    pub async fn connect_with_timeout<T: AsRef<str>>(
        address: T,
        connect_timeout: Duration,
    ) -> Result<Self> {
        let endpoint = Endpoint::from_shared(address.as_ref().to_string())?
            .connect_timeout(connect_timeout)
            .tcp_keepalive(Some(TCP_KEEPALIVE_INTERVAL))
            .http2_keep_alive_interval(HTTP2_KEEPALIVE_INTERVAL)
            .keep_alive_timeout(HTTP2_KEEPALIVE_TIMEOUT)
            .keep_alive_while_idle(true);
        let channel = endpoint.connect().await?;
        Ok(Self {
            client: PrivateNockAppClient::new(channel).max_decoding_message_size(16 * 1024 * 1024),
            auth_token: Self::auth_token_from_env(PRIVATE_GRPC_AUTH_TOKEN_ENV)?,
        })
    }

    // Monitoring ping is handled in MonitoringService, not here.

    pub async fn peek(&mut self, pid: i32, path: Vec<u8>) -> Result<Vec<u8>> {
        let request = PeekRequest { pid, path };

        let request = self.authenticated_request(request);
        let response = self.client.peek(request).await?;
        let response = response.into_inner();

        match response.result {
            Some(peek_response::Result::Data(data)) => Ok(data),
            Some(peek_response::Result::Error(error)) => {
                Err(NockAppGrpcError::Internal(error.message))
            }
            None => Err(NockAppGrpcError::Internal("Empty response".to_string())),
        }
    }

    /// Read one tip's balance. Consume the entire stream before using the snapshot.
    pub async fn balance_by_first_name(
        &mut self,
        first_name: &str,
    ) -> Result<impl Stream<Item = Result<BalanceUpdate>>> {
        let request = self.authenticated_request(BalanceByFirstNameRequest {
            first_name: first_name.to_owned(),
        });
        let response = self.client.balance_by_first_name(request).await?;
        Ok(response.into_inner().map(|page| {
            BalanceUpdate::try_from(page?)
                .map_err(|err| NockAppGrpcError::Serialization(err.to_string()))
        }))
    }

    // pub async fn peek_vase(&mut self, pid: i32, path: Vec<String>) -> Result<Vec<u8>> {
    //     let request = PeekVaseRequest { pid, path };

    //     let response = self.client.peek_vase(request).await?;
    //     let response = response.into_inner();

    //     match response.result {
    //         Some(peek_vase_response::Result::Vase(vase)) => Ok(vase),
    //         Some(peek_vase_response::Result::Error(error)) => {
    //             Err(NockAppGrpcError::Internal(error.message))
    //         }
    //         None => Err(NockAppGrpcError::Internal("Empty response".to_string())),
    //     }
    // }

    /// Subscribe to the node's effect bus over the `WatchEffects` streaming
    /// RPC. `head_filter` is a list of byte strings (e.g., `vec![b"mine".to_vec()]`);
    /// the server forwards only effects whose head atom byte-equals one of
    /// these. Empty filter ⇒ all effects.
    ///
    /// Each yielded item is a `NounSlab` containing the decoded effect noun.
    pub async fn watch_effects(
        &mut self,
        pid: i32,
        head_filter: Vec<Vec<u8>>,
    ) -> Result<impl Stream<Item = Result<NounSlab>>> {
        let request = WatchEffectsRequest { pid, head_filter };
        let request = self.authenticated_request(request);
        let response = self.client.watch_effects(request).await?;
        let inner = response.into_inner();
        let stream = inner.map(|item| match item {
            Ok(msg) => {
                let mut slab = NounSlab::new();
                match super::cue_private_payload(&mut slab, &msg.effect) {
                    Ok(_) => Ok(slab),
                    Err(e) => Err(NockAppGrpcError::Serialization(format!(
                        "JAM decoding of WatchEffects payload failed: {e:?}"
                    ))),
                }
            }
            Err(status) => Err(NockAppGrpcError::Internal(format!(
                "WatchEffects stream error: {status}"
            ))),
        });
        Ok(stream)
    }

    pub async fn poke_response(
        &mut self,
        pid: i32,
        wire: Wire,
        payload: Vec<u8>,
    ) -> Result<PokeResponseResult> {
        let request = PokeRequest {
            pid,
            wire: Some(wire),
            payload,
        };

        let request = self.authenticated_request(request);
        let response = self.client.poke(request).await?;
        let response = response.into_inner();

        match response.result {
            Some(poke_response::Result::Acknowledged(ack)) => {
                Ok(PokeResponseResult::Acknowledged(ack))
            }
            Some(poke_response::Result::Error(error)) => Ok(PokeResponseResult::Error(error)),
            None => Err(NockAppGrpcError::Internal("Empty response".to_string())),
        }
    }

    pub async fn poke(&mut self, pid: i32, wire: Wire, payload: Vec<u8>) -> Result<bool> {
        match self.poke_response(pid, wire, payload).await? {
            PokeResponseResult::Acknowledged(ack) => Ok(ack),
            PokeResponseResult::Error(error) => Err(NockAppGrpcError::Internal(error.message)),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::PrivateNockAppGrpcClient;

    #[test]
    fn bridge_reader_connection_prefers_bridge_reader_token_over_operator() {
        let reader = "fedcba9876543210fedcba9876543210";
        let operator = "0123456789abcdef0123456789abcdef";

        let resolved = PrivateNockAppGrpcClient::resolve_bridge_reader_or_operator_auth_token(
            Some(reader),
            Some(operator),
        )
        .expect("both tokens valid")
        .expect("token selected");
        assert_eq!(resolved.to_str().expect("ascii"), reader);

        let reader_only = PrivateNockAppGrpcClient::resolve_bridge_reader_or_operator_auth_token(
            Some(reader),
            None,
        )
        .expect("reader token valid")
        .expect("reader selected");
        assert_eq!(reader_only.to_str().expect("ascii"), reader);

        let operator_fallback =
            PrivateNockAppGrpcClient::resolve_bridge_reader_or_operator_auth_token(
                Some(""),
                Some(operator),
            )
            .expect("operator fallback valid")
            .expect("operator selected");
        assert_eq!(operator_fallback.to_str().expect("ascii"), operator);

        assert!(
            PrivateNockAppGrpcClient::resolve_bridge_reader_or_operator_auth_token(None, None)
                .expect("unauthenticated dev mode")
                .is_none()
        );
        assert!(
            PrivateNockAppGrpcClient::resolve_bridge_reader_or_operator_auth_token(
                Some("bad\ntoken"),
                Some(operator),
            )
            .is_err()
        );
    }
}
