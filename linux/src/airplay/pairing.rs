//! AirPlay legacy pairing (pair-setup / pair-verify), as used for screen mirroring.

use aes::Aes128;
use anyhow::{Result, bail};
use ctr::Ctr128BE;
use ctr::cipher::{KeyIvInit, StreamCipher};
use ed25519_dalek::{Signature, Signer, SigningKey, Verifier, VerifyingKey};
use sha2::{Digest, Sha512};
use x25519_dalek::{X25519_BASEPOINT_BYTES, x25519};

pub fn sha512_16(parts: &[&[u8]]) -> [u8; 16] {
    let mut h = Sha512::new();
    for p in parts {
        h.update(p);
    }
    h.finalize()[..16].try_into().unwrap()
}

pub fn aes_ctr(key: &[u8; 16], iv: &[u8; 16]) -> Ctr128BE<Aes128> {
    Ctr128BE::<Aes128>::new_from_slices(key, iv).unwrap()
}

/// Per-connection pair-verify state.
pub struct Pairing {
    identity: SigningKey,
    pub ecdh_secret: Option<[u8; 32]>,
    ours: [u8; 32],
    theirs: [u8; 32],
    their_ed: [u8; 32],
    cipher: Option<Ctr128BE<Aes128>>,
}

impl Pairing {
    pub fn new(identity: SigningKey) -> Self {
        Self {
            identity,
            ecdh_secret: None,
            ours: [0; 32],
            theirs: [0; 32],
            their_ed: [0; 32],
            cipher: None,
        }
    }

    pub fn setup(&self, body: &[u8]) -> Result<Vec<u8>> {
        if body.len() != 32 {
            bail!("invalid pair-setup body");
        }
        Ok(self.identity.verifying_key().to_bytes().to_vec())
    }

    /// Step 1 (flag 1) returns our ECDH key + encrypted signature; step 2 (flag 0) verifies theirs.
    pub fn verify(&mut self, body: &[u8], ephemeral: [u8; 32]) -> Result<Vec<u8>> {
        match body.first() {
            Some(1) if body.len() == 68 => {
                self.theirs = body[4..36].try_into()?;
                self.their_ed = body[36..68].try_into()?;
                self.ours = x25519(ephemeral, X25519_BASEPOINT_BYTES);
                let secret = x25519(ephemeral, self.theirs);
                self.ecdh_secret = Some(secret);
                let key = sha512_16(&[b"Pair-Verify-AES-Key", &secret]);
                let iv = sha512_16(&[b"Pair-Verify-AES-IV", &secret]);
                let mut sig = self
                    .identity
                    .sign(&[self.ours, self.theirs].concat())
                    .to_bytes();
                let mut cipher = aes_ctr(&key, &iv);
                cipher.apply_keystream(&mut sig);
                self.cipher = Some(cipher);
                Ok([&self.ours[..], &sig].concat())
            }
            Some(0) if body.len() == 68 => {
                let Some(cipher) = self.cipher.as_mut() else {
                    bail!("pair-verify step 2 before step 1")
                };
                let mut sig: [u8; 64] = body[4..68].try_into()?;
                cipher.apply_keystream(&mut sig);
                VerifyingKey::from_bytes(&self.their_ed)?.verify(
                    &[self.theirs, self.ours].concat(),
                    &Signature::from_bytes(&sig),
                )?;
                Ok(Vec::new())
            }
            _ => bail!("invalid pair-verify body"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Full handshake against a client implemented with the same primitives.
    #[test]
    fn pair_verify_roundtrip() {
        let server = SigningKey::from_bytes(&[7; 32]);
        let client = SigningKey::from_bytes(&[9; 32]);
        let mut p = Pairing::new(server.clone());
        assert_eq!(
            p.setup(&[0; 32]).unwrap(),
            server.verifying_key().to_bytes()
        );

        let c_eph = [3u8; 32];
        let c_pub = x25519(c_eph, X25519_BASEPOINT_BYTES);
        let step1 = [
            &[1, 0, 0, 0][..],
            &c_pub,
            &client.verifying_key().to_bytes(),
        ]
        .concat();
        let resp = p.verify(&step1, [5; 32]).unwrap();
        let s_pub: [u8; 32] = resp[..32].try_into().unwrap();

        let secret = x25519(c_eph, s_pub);
        assert_eq!(Some(secret), p.ecdh_secret);
        let mut cipher = aes_ctr(
            &sha512_16(&[b"Pair-Verify-AES-Key", &secret]),
            &sha512_16(&[b"Pair-Verify-AES-IV", &secret]),
        );
        let mut sig: [u8; 64] = resp[32..].try_into().unwrap();
        cipher.apply_keystream(&mut sig);
        server
            .verifying_key()
            .verify(&[s_pub, c_pub].concat(), &Signature::from_bytes(&sig))
            .unwrap();

        let mut csig = client.sign(&[c_pub, s_pub].concat()).to_bytes();
        cipher.apply_keystream(&mut csig);
        assert!(
            p.verify(&[&[0, 0, 0, 0][..], &csig].concat(), [0; 32])
                .is_ok()
        );

        csig[0] ^= 1;
        let mut p2 = Pairing::new(server);
        p2.verify(&step1, [5; 32]).unwrap();
        assert!(
            p2.verify(&[&[0, 0, 0, 0][..], &csig].concat(), [0; 32])
                .is_err()
        );
    }
}
