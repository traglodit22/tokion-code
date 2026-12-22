//! Zero-knowledge end-to-end encryption using X25519 + per-epoch HKDF-SHA256 + ChaCha20-Poly1305.
//!
//! Security properties:
//! - Fresh random 16-byte `epoch` per channel instance derives a unique AEAD key via HKDF salt,
//!   preventing `(key, nonce)` reuse across reconnects (RFC 8439).
//! - Direction-separated nonces (`0x01` daemon->client, `0x02` client->daemon) prevent collision
//!   between send and receive streams.
//! - Strictly monotonic `seq` counter inside each epoch + retired-epoch LRU prevent replay attacks.
//! - AAD binds `(version, daemon_id, client_id, epoch, seq)` to every ciphertext envelope.

use std::collections::VecDeque;

use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine as _;
use chacha20poly1305::aead::{Aead, KeyInit, Payload};
use chacha20poly1305::{ChaCha20Poly1305, Nonce};
use hkdf::Hkdf;
use rand::rngs::OsRng;
use rand::RngCore;
use sha2::Sha256;
use thiserror::Error;
use x25519_dalek::{PublicKey, StaticSecret};

use crate::types::{EncryptedEnvelope, RelayFrame};

pub const PROTOCOL_VERSION: u8 = 1;
const HKDF_SALT_PREFIX: &[u8] = b"tokion-code-e2e-v1";
const MAX_RETIRED_EPOCHS: usize = 64;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChannelRole {
    Daemon,
    Client,
}

impl ChannelRole {
    fn send_dir(self) -> u8 {
        match self {
            ChannelRole::Daemon => 0x01,
            ChannelRole::Client => 0x02,
        }
    }

    fn recv_dir(self) -> u8 {
        match self {
            ChannelRole::Daemon => 0x02,
            ChannelRole::Client => 0x01,
        }
    }
}

#[derive(Debug, Error)]
pub enum CryptoError {
    #[error("invalid base64 encoding")]
    InvalidBase64,
    #[error("invalid key length (expected 32 bytes)")]
    InvalidKeyLength,
    #[error("invalid epoch length (expected 16 bytes)")]
    InvalidEpochLength,
    #[error("unsupported envelope version: {0}")]
    UnsupportedVersion(u8),
    #[error("envelope identity mismatch")]
    IdentityMismatch,
    #[error("replayed epoch detected")]
    EpochReplayDetected,
    #[error("replayed or out-of-order sequence number: {got} <= {last}")]
    ReplayDetected { got: u64, last: u64 },
    #[error("sequence counter exhausted")]
    SequenceExhausted,
    #[error("AEAD encryption/decryption failed")]
    AeadFailure,
    #[error("frame serialization error: {0}")]
    Serialization(#[from] serde_json::Error),
}

pub struct DeviceKeypair {
    secret: StaticSecret,
    public: PublicKey,
}

impl DeviceKeypair {
    pub fn generate() -> Self {
        let secret = StaticSecret::random_from_rng(OsRng);
        let public = PublicKey::from(&secret);
        Self { secret, public }
    }

    pub fn from_secret_b64(b64: &str) -> Result<Self, CryptoError> {
        let bytes = decode_key32(b64)?;
        let secret = StaticSecret::from(bytes);
        let public = PublicKey::from(&secret);
        Ok(Self { secret, public })
    }

    pub fn secret_b64(&self) -> String {
        URL_SAFE_NO_PAD.encode(self.secret.to_bytes())
    }

    pub fn public_b64(&self) -> String {
        URL_SAFE_NO_PAD.encode(self.public.as_bytes())
    }

    pub fn public_bytes(&self) -> [u8; 32] {
        *self.public.as_bytes()
    }

    pub fn diffie_hellman(&self, peer_pk: &PublicKey) -> [u8; 32] {
        *self.secret.diffie_hellman(peer_pk).as_bytes()
    }
}

pub fn decode_key32(b64: &str) -> Result<[u8; 32], CryptoError> {
    let raw = URL_SAFE_NO_PAD
        .decode(b64.trim())
        .map_err(|_| CryptoError::InvalidBase64)?;
    if raw.len() != 32 {
        return Err(CryptoError::InvalidKeyLength);
    }
    let mut arr = [0u8; 32];
    arr.copy_from_slice(&raw);
    Ok(arr)
}

fn decode_epoch16(b64: &str) -> Result<[u8; 16], CryptoError> {
    let raw = URL_SAFE_NO_PAD
        .decode(b64.trim())
        .map_err(|_| CryptoError::InvalidBase64)?;
    if raw.len() != 16 {
        return Err(CryptoError::InvalidEpochLength);
    }
    let mut arr = [0u8; 16];
    arr.copy_from_slice(&raw);
    Ok(arr)
}

fn make_nonce(dir: u8, seq: u64) -> Nonce {
    let mut n = [0u8; 12];
    n[0] = dir;
    n[1..9].copy_from_slice(&seq.to_le_bytes());
    *Nonce::from_slice(&n)
}

fn make_aad(version: u8, daemon_id: &str, client_id: &str, epoch: &[u8; 16], seq: u64) -> Vec<u8> {
    let mut aad = Vec::with_capacity(32 + daemon_id.len() + client_id.len());
    aad.push(version);
    aad.extend_from_slice(&(daemon_id.len() as u32).to_le_bytes());
    aad.extend_from_slice(daemon_id.as_bytes());
    aad.extend_from_slice(&(client_id.len() as u32).to_le_bytes());
    aad.extend_from_slice(client_id.as_bytes());
    aad.extend_from_slice(epoch);
    aad.extend_from_slice(&seq.to_le_bytes());
    aad
}

fn derive_epoch_cipher(
    shared: &[u8; 32],
    local_bytes: &[u8; 32],
    peer_bytes: &[u8; 32],
    daemon_id: &str,
    client_id: &str,
    epoch: &[u8; 16],
) -> Result<ChaCha20Poly1305, CryptoError> {
    let (pk_a, pk_b) = if local_bytes <= peer_bytes {
        (local_bytes, peer_bytes)
    } else {
        (peer_bytes, local_bytes)
    };
    let mut salt = Vec::with_capacity(HKDF_SALT_PREFIX.len() + epoch.len());
    salt.extend_from_slice(HKDF_SALT_PREFIX);
    salt.extend_from_slice(epoch);

    let mut info = Vec::with_capacity(64 + daemon_id.len() + client_id.len() + 2);
    info.extend_from_slice(pk_a);
    info.extend_from_slice(pk_b);
    info.push(b'|');
    info.extend_from_slice(daemon_id.as_bytes());
    info.push(b'|');
    info.extend_from_slice(client_id.as_bytes());

    let hk = Hkdf::<Sha256>::new(Some(&salt), shared);
    let mut okm = [0u8; 32];
    hk.expand(&info, &mut okm)
        .map_err(|_| CryptoError::AeadFailure)?;
    Ok(ChaCha20Poly1305::new((&okm).into()))
}

/// Stateful bidirectional E2E encrypted channel with per-epoch keys & strict replay protection.
pub struct E2eChannel {
    role: ChannelRole,
    daemon_id: String,
    client_id: String,
    local_bytes: [u8; 32],
    peer_bytes: [u8; 32],
    local_pk_b64: String,
    peer_pk_b64: String,
    shared: [u8; 32],
    send_epoch: [u8; 16],
    send_epoch_b64: String,
    send_cipher: ChaCha20Poly1305,
    send_seq: u64,
    recv_epoch: Option<[u8; 16]>,
    recv_cipher: Option<ChaCha20Poly1305>,
    last_recv_seq: u64,
    retired_epochs: VecDeque<[u8; 16]>,
}

impl E2eChannel {
    pub fn new(
        role: ChannelRole,
        local: &DeviceKeypair,
        peer_pk_b64: &str,
        daemon_id: impl Into<String>,
        client_id: impl Into<String>,
    ) -> Result<Self, CryptoError> {
        let daemon_id = daemon_id.into();
        let client_id = client_id.into();
        let peer_bytes = decode_key32(peer_pk_b64)?;
        let peer_pk = PublicKey::from(peer_bytes);
        let shared = local.diffie_hellman(&peer_pk);
        let local_bytes = local.public_bytes();

        let mut send_epoch = [0u8; 16];
        OsRng.fill_bytes(&mut send_epoch);
        let send_cipher = derive_epoch_cipher(
            &shared,
            &local_bytes,
            &peer_bytes,
            &daemon_id,
            &client_id,
            &send_epoch,
        )?;

        Ok(Self {
            role,
            daemon_id,
            client_id,
            local_bytes,
            peer_bytes,
            local_pk_b64: local.public_b64(),
            peer_pk_b64: URL_SAFE_NO_PAD.encode(peer_bytes),
            shared,
            send_epoch,
            send_epoch_b64: URL_SAFE_NO_PAD.encode(send_epoch),
            send_cipher,
            send_seq: 0,
            recv_epoch: None,
            recv_cipher: None,
            last_recv_seq: 0,
            retired_epochs: VecDeque::new(),
        })
    }

    pub fn peer_pk_b64(&self) -> &str {
        &self.peer_pk_b64
    }

    pub fn client_id(&self) -> &str {
        &self.client_id
    }

    pub fn send_epoch(&self) -> &[u8; 16] {
        &self.send_epoch
    }

    pub fn encrypt_frame(&mut self, frame: &RelayFrame) -> Result<EncryptedEnvelope, CryptoError> {
        let next_seq = self
            .send_seq
            .checked_add(1)
            .ok_or(CryptoError::SequenceExhausted)?;
        let plaintext = serde_json::to_vec(frame)?;
        let nonce = make_nonce(self.role.send_dir(), next_seq);
        let aad = make_aad(
            PROTOCOL_VERSION,
            &self.daemon_id,
            &self.client_id,
            &self.send_epoch,
            next_seq,
        );
        let ct = self
            .send_cipher
            .encrypt(
                &nonce,
                Payload {
                    msg: &plaintext,
                    aad: &aad,
                },
            )
            .map_err(|_| CryptoError::AeadFailure)?;
        self.send_seq = next_seq;
        Ok(EncryptedEnvelope {
            version: PROTOCOL_VERSION,
            daemon_id: self.daemon_id.clone(),
            client_id: self.client_id.clone(),
            sender_pk_b64: self.local_pk_b64.clone(),
            epoch_b64: self.send_epoch_b64.clone(),
            seq: next_seq,
            ciphertext_b64: URL_SAFE_NO_PAD.encode(ct),
        })
    }

    pub fn decrypt_envelope(&mut self, env: &EncryptedEnvelope) -> Result<RelayFrame, CryptoError> {
        if env.version != PROTOCOL_VERSION {
            return Err(CryptoError::UnsupportedVersion(env.version));
        }
        if env.daemon_id != self.daemon_id
            || env.client_id != self.client_id
            || env.sender_pk_b64 != self.peer_pk_b64
        {
            return Err(CryptoError::IdentityMismatch);
        }
        let epoch = decode_epoch16(&env.epoch_b64)?;
        let ct = URL_SAFE_NO_PAD
            .decode(env.ciphertext_b64.trim())
            .map_err(|_| CryptoError::InvalidBase64)?;
        let nonce = make_nonce(self.role.recv_dir(), env.seq);
        let aad = make_aad(env.version, &env.daemon_id, &env.client_id, &epoch, env.seq);

        if self.recv_epoch == Some(epoch) {
            if env.seq <= self.last_recv_seq {
                return Err(CryptoError::ReplayDetected {
                    got: env.seq,
                    last: self.last_recv_seq,
                });
            }
            let cipher = self.recv_cipher.as_ref().ok_or(CryptoError::AeadFailure)?;
            let plaintext = cipher
                .decrypt(
                    &nonce,
                    Payload {
                        msg: &ct,
                        aad: &aad,
                    },
                )
                .map_err(|_| CryptoError::AeadFailure)?;
            let frame: RelayFrame = serde_json::from_slice(&plaintext)?;
            self.last_recv_seq = env.seq;
            return Ok(frame);
        }

        // Cross-epoch transition: reject retired epochs, verify AEAD BEFORE updating state.
        if self.retired_epochs.contains(&epoch) {
            return Err(CryptoError::EpochReplayDetected);
        }
        let candidate_cipher = derive_epoch_cipher(
            &self.shared,
            &self.local_bytes,
            &self.peer_bytes,
            &self.daemon_id,
            &self.client_id,
            &epoch,
        )?;
        let plaintext = candidate_cipher
            .decrypt(
                &nonce,
                Payload {
                    msg: &ct,
                    aad: &aad,
                },
            )
            .map_err(|_| CryptoError::AeadFailure)?;
        let frame: RelayFrame = serde_json::from_slice(&plaintext)?;

        if let Some(prev) = self.recv_epoch.replace(epoch) {
            if self.retired_epochs.len() >= MAX_RETIRED_EPOCHS {
                self.retired_epochs.pop_front();
            }
            self.retired_epochs.push_back(prev);
        }
        self.recv_cipher = Some(candidate_cipher);
        self.last_recv_seq = env.seq;
        Ok(frame)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::{ClientCommand, PairingUri};

    fn make_pair() -> (E2eChannel, E2eChannel, DeviceKeypair, DeviceKeypair) {
        let dk = DeviceKeypair::generate();
        let ck = DeviceKeypair::generate();
        let daemon = E2eChannel::new(
            ChannelRole::Daemon,
            &dk,
            &ck.public_b64(),
            "daemon-1",
            "client-1",
        )
        .unwrap();
        let client = E2eChannel::new(
            ChannelRole::Client,
            &ck,
            &dk.public_b64(),
            "daemon-1",
            "client-1",
        )
        .unwrap();
        (daemon, client, dk, ck)
    }

    #[test]
    fn roundtrip_bidirectional_and_replay_rejected() {
        let (mut daemon, mut client, _, _) = make_pair();
        let cmd = RelayFrame::Command {
            id: "c1".into(),
            command: ClientCommand::Ping { ts_ms: 42 },
        };
        let env = client.encrypt_frame(&cmd).unwrap();
        let got = daemon.decrypt_envelope(&env).unwrap();
        assert!(matches!(got, RelayFrame::Command { id, .. } if id == "c1"));

        // Replay must fail.
        assert!(matches!(
            daemon.decrypt_envelope(&env),
            Err(CryptoError::ReplayDetected { got: 1, last: 1 })
        ));

        // Reverse direction uses separate nonce namespace and seq=1 succeeds.
        let pong = RelayFrame::Pong { ts_ms: 42 };
        let resp_env = daemon.encrypt_frame(&pong).unwrap();
        assert_eq!(resp_env.seq, 1);
        let resp = client.decrypt_envelope(&resp_env).unwrap();
        assert!(matches!(resp, RelayFrame::Pong { ts_ms: 42 }));
    }

    #[test]
    fn reconnect_uses_fresh_epoch_and_blocks_old_epoch_replay() {
        let (mut daemon, mut client1, dk, ck) = make_pair();
        let old_env = client1
            .encrypt_frame(&RelayFrame::PairRequest {
                pairing_code: "secret-code".into(),
                client_name: Some("iPhone".into()),
            })
            .unwrap();
        // Pairing code must NOT appear in plaintext envelope JSON.
        let raw_json = serde_json::to_string(&old_env).unwrap();
        assert!(!raw_json.contains("secret-code"));
        let decoded = daemon.decrypt_envelope(&old_env).unwrap();
        assert!(
            matches!(decoded, RelayFrame::PairRequest { pairing_code, .. } if pairing_code == "secret-code")
        );

        // Client reconnects with a fresh E2eChannel (new random epoch, seq=1 again).
        let mut client2 = E2eChannel::new(
            ChannelRole::Client,
            &ck,
            &dk.public_b64(),
            "daemon-1",
            "client-1",
        )
        .unwrap();
        assert_ne!(client1.send_epoch(), client2.send_epoch());
        let new_env = client2
            .encrypt_frame(&RelayFrame::Pong { ts_ms: 99 })
            .unwrap();
        assert_eq!(new_env.seq, 1);
        assert!(matches!(
            daemon.decrypt_envelope(&new_env).unwrap(),
            RelayFrame::Pong { ts_ms: 99 }
        ));

        // Replaying old epoch envelope must be rejected.
        assert!(matches!(
            daemon.decrypt_envelope(&old_env),
            Err(CryptoError::EpochReplayDetected)
        ));
    }

    #[test]
    fn tamper_and_wrong_peer_rejected() {
        let (mut daemon, mut client, _, _) = make_pair();
        let env = client
            .encrypt_frame(&RelayFrame::Pong { ts_ms: 1 })
            .unwrap();

        // Tamper seq (AAD bound).
        let mut bad_seq = env.clone();
        bad_seq.seq = 2;
        assert!(matches!(
            daemon.decrypt_envelope(&bad_seq),
            Err(CryptoError::AeadFailure)
        ));

        // Tamper ciphertext.
        let mut raw = URL_SAFE_NO_PAD.decode(&env.ciphertext_b64).unwrap();
        raw[0] ^= 0xff;
        let mut bad_ct = env.clone();
        bad_ct.ciphertext_b64 = URL_SAFE_NO_PAD.encode(raw);
        assert!(matches!(
            daemon.decrypt_envelope(&bad_ct),
            Err(CryptoError::AeadFailure)
        ));

        // Attacker with different key cannot decrypt.
        let eve_key = DeviceKeypair::generate();
        let mut eve = E2eChannel::new(
            ChannelRole::Daemon,
            &eve_key,
            &env.sender_pk_b64,
            "daemon-1",
            "client-1",
        )
        .unwrap();
        assert!(matches!(
            eve.decrypt_envelope(&env),
            Err(CryptoError::AeadFailure)
        ));
    }

    #[test]
    fn pairing_uri_roundtrip_and_validation() {
        let dk = DeviceKeypair::generate();
        let uri = PairingUri {
            relay: "wss://apirf.ru/relay/ws".into(),
            daemon_id: "d-123".into(),
            daemon_pk_b64: dk.public_b64(),
            code: "abcDEF12".into(),
        };
        let encoded = uri.to_uri();
        assert_eq!(PairingUri::parse_uri(&encoded).unwrap(), uri);

        assert!(PairingUri::parse_uri("http://evil.invalid/?x=1").is_err());
        assert!(PairingUri::parse_uri(
            "tokioncode://pair?relay=ws://evil.invalid/ws&daemon=d1&pk=aaaa&code=123456"
        )
        .is_err());
        assert!(PairingUri::parse_uri(
            "tokioncode://pair?relay=wss://apirf.ru/relay/ws&daemon=../bad&pk=aaaa&code=123456"
        )
        .is_err());
    }
}
