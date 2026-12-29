//! 端到端加密包（对齐 secret-hub.py：X25519 + HKDF-SHA256 + ChaCha20-Poly1305）。

use anyhow::{Context, anyhow};
use base64::{Engine as _, engine::general_purpose::STANDARD as B64};
use chacha20poly1305::aead::{Aead, KeyInit};
use chacha20poly1305::{ChaCha20Poly1305, Nonce};
use hkdf::Hkdf;
use rand::RngCore;
use serde::{Deserialize, Serialize};
use sha2::Sha256;
use x25519_dalek::{PublicKey, StaticSecret};

const HKDF_INFO: &[u8] = b"muse-hub-sealed-secret-v1";

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SealedPackage {
    pub alg: String,
    pub epk_b64: String,
    pub nonce_b64: String,
    pub ct_b64: String,
    pub label: String,
}

pub fn keygen() -> (String, String) {
    let secret = StaticSecret::random_from_rng(rand::thread_rng());
    let public = PublicKey::from(&secret);
    (B64.encode(secret.to_bytes()), B64.encode(public.to_bytes()))
}

pub fn seal(recipient_pub_b64: &str, label: &str, plaintext: &[u8]) -> anyhow::Result<SealedPackage> {
    let pub_bytes: [u8; 32] = B64
        .decode(recipient_pub_b64.trim())
        .context("decode recipient pubkey")?
        .try_into()
        .map_err(|_| anyhow!("recipient pubkey must be 32 bytes"))?;
    let recipient_pub = PublicKey::from(pub_bytes);

    let eph_secret = StaticSecret::random_from_rng(rand::thread_rng());
    let eph_pub = PublicKey::from(&eph_secret);
    let shared = eph_secret.diffie_hellman(&recipient_pub);

    let hk = Hkdf::<Sha256>::new(None, shared.as_bytes());
    let mut key = [0u8; 32];
    hk.expand(HKDF_INFO, &mut key)
        .map_err(|_| anyhow!("hkdf expand failed"))?;

    let mut nonce_bytes = [0u8; 12];
    rand::thread_rng().fill_bytes(&mut nonce_bytes);

    let cipher = ChaCha20Poly1305::new_from_slice(&key)?;
    let ct = cipher
        .encrypt(Nonce::from_slice(&nonce_bytes), plaintext)
        .map_err(|_| anyhow!("chacha20poly1305 encrypt failed"))?;

    Ok(SealedPackage {
        alg: "x25519-hkdf-sha256-chacha20poly1305".into(),
        epk_b64: B64.encode(eph_pub.to_bytes()),
        nonce_b64: B64.encode(nonce_bytes),
        ct_b64: B64.encode(ct),
        label: label.to_string(),
    })
}

pub fn unseal(recipient_priv_b64: &str, pkg: &SealedPackage) -> anyhow::Result<Vec<u8>> {
    let priv_bytes: [u8; 32] = B64
        .decode(recipient_priv_b64.trim())
        .context("decode private key")?
        .try_into()
        .map_err(|_| anyhow!("private key must be 32 bytes"))?;
    let epk_bytes: [u8; 32] = B64
        .decode(pkg.epk_b64.trim())
        .context("decode ephemeral pubkey")?
        .try_into()
        .map_err(|_| anyhow!("ephemeral pubkey must be 32 bytes"))?;
    let nonce_bytes: [u8; 12] = B64
        .decode(pkg.nonce_b64.trim())
        .context("decode nonce")?
        .try_into()
        .map_err(|_| anyhow!("nonce must be 12 bytes"))?;
    let ct = B64.decode(pkg.ct_b64.trim()).context("decode ciphertext")?;

    let secret = StaticSecret::from(priv_bytes);
    let epk = PublicKey::from(epk_bytes);
    let shared = secret.diffie_hellman(&epk);

    let hk = Hkdf::<Sha256>::new(None, shared.as_bytes());
    let mut key = [0u8; 32];
    hk.expand(HKDF_INFO, &mut key)
        .map_err(|_| anyhow!("hkdf expand failed"))?;

    let cipher = ChaCha20Poly1305::new_from_slice(&key)?;
    let pt = cipher
        .decrypt(Nonce::from_slice(&nonce_bytes), ct.as_ref())
        .map_err(|_| anyhow!("decryption failed (wrong key or tampered package)"))?;
    Ok(pt)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn seal_and_unseal_roundtrip() {
        let (priv_b64, pub_b64) = keygen();
        let pkg = seal(&pub_b64, "API_KEY", b"super-secret-value").unwrap();
        let plain = unseal(&priv_b64, &pkg).unwrap();
        assert_eq!(plain, b"super-secret-value");
    }
}
