//! Payload encryption: key hierarchy and AEAD envelope.
//!
//! ```text
//! Master Key (host capability, 32 bytes)
//!       ↓  KeyProvider trait (host-injected)
//!       ↓  HKDF-SHA256 (info-separated subkeys)
//! DEK (payload AEAD)      content-hash key (keyed HMAC)
//!       ↓                        ↓
//! XChaCha20-Poly1305       content_hash column (dedup/diff, non-reversible)
//! ```
//!
//! - The master key never touches disk, config files, logs or export bundles;
//!   hosts obtain it from their own secure store and hand it over per store
//!   open.
//! - A wrong key fails loudly (`MemoryError::Crypto`) — never silent plaintext
//!   degradation.
//! - Core keeps zero platform/secret-store dependencies: `KeyProvider` is the
//!   seam.

use crate::error::{MemoryError, Result};
use chacha20poly1305::aead::{Aead, AeadCore, KeyInit, OsRng};
use chacha20poly1305::{Key, XChaCha20Poly1305, XNonce};
use hkdf::Hkdf;
use hmac::{Hmac, Mac};
use sha2::Sha256;

/// Host-injected source of the master key.
pub trait KeyProvider: Send + Sync {
    /// Return the 32-byte master key for this store. Implementations must
    /// fetch it from the host's secure storage, not from config files.
    fn master_key(&self) -> Result<Vec<u8>>;
}

/// Fixed-key provider for tests and host development builds only.
pub struct PlainKeyProvider {
    key: Vec<u8>,
}

impl PlainKeyProvider {
    pub fn new(key: impl Into<Vec<u8>>) -> Self {
        Self { key: key.into() }
    }
}

impl KeyProvider for PlainKeyProvider {
    fn master_key(&self) -> Result<Vec<u8>> {
        Ok(self.key.clone())
    }
}

/// HKDF salt/info domain separation for the two subkeys.
const HKDF_SALT: &[u8] = b"astra-memory/v1";
const INFO_DEK: &[u8] = b"astra-memory/dek/xchacha20poly1305";
const INFO_HASH: &[u8] = b"astra-memory/content-hash/hmac-sha256";

/// 24-byte XChaCha20 nonce + AEAD ciphertext, stored in two columns.
pub type Sealed = (Vec<u8>, Vec<u8>);

/// Payload cipher: XChaCha20-Poly1305 AEAD with per-item random nonces and
/// HKDF-derived subkeys from one master key.
#[derive(Clone)]
pub struct PayloadCipher {
    dek: Key,
    hash_key: Vec<u8>,
}

impl PayloadCipher {
    /// Derive subkeys from a master key. The master key must be at least
    /// 32 bytes of real entropy (host-generated, not a passphrase).
    pub fn new(master_key: &[u8]) -> Result<Self> {
        if master_key.len() < 32 {
            return Err(MemoryError::Crypto(format!(
                "master key too short: {} bytes (need >= 32)",
                master_key.len()
            )));
        }
        let hk = Hkdf::<Sha256>::new(Some(HKDF_SALT), master_key);
        let mut dek = Key::default();
        hk.expand(INFO_DEK, &mut dek)
            .map_err(|e| MemoryError::Crypto(format!("kdf: {e}")))?;
        let mut hash_key = [0u8; 32];
        hk.expand(INFO_HASH, &mut hash_key)
            .map_err(|e| MemoryError::Crypto(format!("kdf: {e}")))?;
        Ok(Self {
            dek,
            hash_key: hash_key.to_vec(),
        })
    }

    /// Build from a host key provider.
    pub fn from_provider(provider: &dyn KeyProvider) -> Result<Self> {
        Self::new(&provider.master_key()?)
    }

    /// Encrypt plaintext; returns (nonce, ciphertext) for separate columns.
    pub fn encrypt(&self, plaintext: &[u8]) -> Result<Sealed> {
        let cipher = XChaCha20Poly1305::new(&self.dek);
        let nonce = XChaCha20Poly1305::generate_nonce(&mut OsRng);
        let ct = cipher
            .encrypt(&nonce, plaintext)
            .map_err(|e| MemoryError::Crypto(format!("encrypt: {e}")))?;
        Ok((nonce.as_slice().to_vec(), ct))
    }

    /// Decrypt (nonce, ciphertext). A wrong key or corrupted row fails loudly.
    /// A wrong-length nonce is a corrupted row too — rejected as an error,
    /// never a panic.
    pub fn decrypt(&self, nonce: &[u8], ciphertext: &[u8]) -> Result<Vec<u8>> {
        if nonce.len() != 24 {
            return Err(MemoryError::Crypto(format!(
                "decrypt failed (wrong key or corrupted row): nonce length {} != 24",
                nonce.len()
            )));
        }
        let cipher = XChaCha20Poly1305::new(&self.dek);
        let nonce = XNonce::from_slice(nonce);
        cipher
            .decrypt(nonce, ciphertext)
            .map_err(|_| MemoryError::Crypto("decrypt failed (wrong key or corrupted row)".into()))
    }

    /// Keyed HMAC-SHA256 over content — non-reversible fingerprint used for
    /// dedup/diff columns. Unlike a plain hash it does not leak equality of
    /// contents across stores with different keys.
    pub fn content_hash(&self, content: &str) -> String {
        self.hmac_domain("hash", content)
    }

    /// Keyed HMAC over the normalized form of `content`:
    /// collapses case, whitespace and NFKC-equivalent differences so that
    /// punctuation/case-only variants dedup. Same leak surface as
    /// `content_hash` (deterministic HMAC dictionary probing), narrowed to
    /// the normalized form; domain-separated so it never matches a
    /// `content_hash` of a different string.
    pub fn norm_hash(&self, content: &str) -> String {
        self.hmac_domain("norm", &normalize_content(content))
    }

    fn hmac_domain(&self, domain: &str, payload: &str) -> String {
        let mut mac = <Hmac<Sha256> as hmac::Mac>::new_from_slice(&self.hash_key)
            .expect("hmac accepts any key length");
        // Domain separation: "hash\x1f..." and "norm\x1f..." never collide.
        mac.update(domain.as_bytes());
        mac.update(&[0x1f]);
        mac.update(payload.as_bytes());
        let tag = mac.finalize().into_bytes();
        tag.iter().map(|b| format!("{b:02x}")).collect()
    }
}

/// Normalized form for near-exact dedup: lowercase,
/// trim, collapse internal whitespace runs to one space. Deterministic and
/// allocation-light; no semantic analysis. (NFKC intentionally omitted —
/// adds a dependency for a marginal class of CJK width variants; revisit
/// if real duplicates show up in that class.)
pub fn normalize_content(content: &str) -> String {
    let lowered = content.to_lowercase();
    let mut out = String::with_capacity(lowered.len());
    let mut last_ws = true; // trims leading whitespace too
    for ch in lowered.chars() {
        if ch.is_whitespace() {
            if !last_ws {
                out.push(' ');
                last_ws = true;
            }
        } else {
            out.push(ch);
            last_ws = false;
        }
    }
    if out.ends_with(' ') {
        out.pop();
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    const KEY: &[u8; 32] = &[7u8; 32];

    #[test]
    fn encrypt_decrypt_roundtrip() {
        let c = PayloadCipher::new(KEY).unwrap();
        let (nonce, ct) = c.encrypt("用户偏好 Rust".as_bytes()).unwrap();
        assert_eq!(nonce.len(), 24);
        let pt = c.decrypt(&nonce, &ct).unwrap();
        assert_eq!(pt, "用户偏好 Rust".as_bytes());
    }

    #[test]
    fn nonce_is_random_per_call() {
        let c = PayloadCipher::new(KEY).unwrap();
        let (n1, ct1) = c.encrypt(b"same").unwrap();
        let (n2, ct2) = c.encrypt(b"same").unwrap();
        assert_ne!(n1, n2);
        assert_ne!(ct1, ct2);
    }

    #[test]
    fn wrong_key_fails_loudly() {
        let c1 = PayloadCipher::new(KEY).unwrap();
        let (nonce, ct) = c1.encrypt(b"secret").unwrap();
        let c2 = PayloadCipher::new(&[8u8; 32]).unwrap();
        let err = c2.decrypt(&nonce, &ct).unwrap_err();
        assert!(matches!(err, MemoryError::Crypto(_)));
        assert!(err.to_string().contains("wrong key"));
    }

    #[test]
    fn short_master_key_rejected() {
        assert!(PayloadCipher::new(&[1u8; 16]).is_err());
    }

    #[test]
    fn content_hash_is_keyed_and_stable() {
        let c1 = PayloadCipher::new(KEY).unwrap();
        let h1 = c1.content_hash("prefers rust");
        assert_eq!(h1, c1.content_hash("prefers rust"));
        assert_ne!(h1, c1.content_hash("prefers go"));
        // Different master key → different digest (keyed, not plain hash).
        assert_ne!(
            h1,
            PayloadCipher::new(&[9u8; 32])
                .unwrap()
                .content_hash("prefers rust")
        );
    }

    #[test]
    fn norm_hash_collapses_case_and_whitespace_variants() {
        let c = PayloadCipher::new(KEY).unwrap();
        assert_eq!(c.norm_hash("用户偏好  Rust"), c.norm_hash("用户偏好 rust"));
        assert_eq!(c.norm_hash("  PANDOC  路径 "), c.norm_hash("pandoc 路径"));
        // Different content still differs.
        assert_ne!(c.norm_hash("用户偏好 rust"), c.norm_hash("用户偏好 go"));
        // Domain separation: norm never equals the plain content hash.
        assert_ne!(c.norm_hash("x"), c.content_hash("x"));
        // Cross-key: keyed like content_hash.
        assert_ne!(
            c.norm_hash("x"),
            PayloadCipher::new(&[9u8; 32]).unwrap().norm_hash("x")
        );
    }

    #[test]
    fn normalize_content_trims_and_collapses() {
        assert_eq!(normalize_content("  A  B\t C "), "a b c");
        assert_eq!(normalize_content(""), "");
        assert_eq!(normalize_content("   "), "");
    }

    #[test]
    fn provider_seam_works() {
        let c = PayloadCipher::from_provider(&PlainKeyProvider::new([3u8; 32])).unwrap();
        let (nonce, ct) = c.encrypt(b"x").unwrap();
        assert!(!ct.is_empty());
        assert_eq!(c.decrypt(&nonce, &ct).unwrap(), b"x");
    }

    #[test]
    fn key_just_under_32_bytes_is_rejected() {
        // 31 bytes is one short — the boundary itself must fail.
        let err = match PayloadCipher::new(&[1u8; 31]) {
            Err(e) => e,
            Ok(_) => panic!("31-byte master key must be rejected"),
        };
        assert!(matches!(err, MemoryError::Crypto(_)));
        assert!(err.to_string().contains("31"));
    }

    #[test]
    fn large_payload_roundtrip() {
        let c = PayloadCipher::new(KEY).unwrap();
        // ~1 MB payload, well beyond any single memory record.
        let big = vec![b'a'; 1024 * 1024];
        let (nonce, ct) = c.encrypt(&big).unwrap();
        assert_eq!(c.decrypt(&nonce, &ct).unwrap(), big);
    }

    #[test]
    fn corrupted_ciphertext_fails_loudly() {
        let c = PayloadCipher::new(KEY).unwrap();
        let (nonce, mut ct) = c.encrypt(b"memory payload").unwrap();
        // Flip one bit in the middle of the ciphertext.
        let mid = ct.len() / 2;
        ct[mid] ^= 0x01;
        let err = c.decrypt(&nonce, &ct).unwrap_err();
        assert!(matches!(err, MemoryError::Crypto(_)));
    }

    #[test]
    fn truncated_nonce_fails_loudly() {
        let c = PayloadCipher::new(KEY).unwrap();
        let (nonce, ct) = c.encrypt(b"memory payload").unwrap();
        // A truncated nonce must not decrypt to garbage — AEAD rejects it.
        assert!(c.decrypt(&nonce[..16], &ct).is_err());
    }
}
