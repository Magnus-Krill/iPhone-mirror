//! AirPlay PIN pairing (pair-pin-start, pair-setup-pin), which some clients insist on, for
//! example iPads with a "require AirPlay pairing" restriction. It is SRP-6a in Apple's variant
//! (SHA-1, 2048-bit group, 40-byte session key), after which both sides swap their ed25519
//! keys under AES-GCM.

use aes::Aes128;
use aes_gcm::aead::consts::U16;
use aes_gcm::{AeadInOut, AesGcm, KeyInit};
use anyhow::{Result, bail};
use num_bigint::BigUint;
use sha1::{Digest, Sha1};

use super::pairing::sha512_16;

/// RFC 5054 2048-bit group, generator 2.
const N_HEX: &[u8] = b"AC6BDB41324A9A9BF166DE5E1389582FAF72B6651987EE07FC3192943DB56050A37329CBB4\
A099ED8193E0757767A13DD52312AB4B03310DCD7F48A9DA04FD50E8083969EDB767B0CF6095179A163AB3661A05FBD5FA\
AAE82918A9962F0B93B855F97993EC975EEAA80D740ADBF4FF747359D041D5C33EA71D281E446B14773BCA97B43A23FB80\
1676BD207A436C6481F1D2B9078717461A5B9D32E688F87748544523B524B0D57D5EA77A2775D2ECFA032CFBDBF52FB378\
6160279004E57AE6AF874E7303CE53299CCC041C7BC308D82A5698F3A8D0C38271AE35F8E9DBFBB694B5C803D89F7AE435\
DE236D525F54759B65E372FCD68EF20FA7111F9E4AFF73";

type Gcm = AesGcm<Aes128, U16>;

fn n() -> BigUint {
    BigUint::parse_bytes(N_HEX, 16).unwrap()
}

fn g() -> BigUint {
    BigUint::from(2u8)
}

fn sha1(parts: &[&[u8]]) -> [u8; 20] {
    let mut h = Sha1::new();
    for p in parts {
        h.update(p);
    }
    h.finalize().into()
}

/// Left-pad to the size of N, as RFC 5054 hashes k and u.
fn pad(v: &BigUint) -> Vec<u8> {
    let b = v.to_bytes_be();
    [vec![0; 256 - b.len()], b].concat()
}

fn num(parts: &[&[u8]]) -> BigUint {
    BigUint::from_bytes_be(&sha1(parts))
}

/// Apple's session key: SHA-1 of S with a 4-byte counter 0 and 1, concatenated.
fn session_key(s: &BigUint) -> [u8; 40] {
    let s = s.to_bytes_be();
    let mut k = [0u8; 40];
    k[..20].copy_from_slice(&sha1(&[&s, &[0, 0, 0, 0]]));
    k[20..].copy_from_slice(&sha1(&[&s, &[0, 0, 0, 1]]));
    k
}

fn proof_m(user: &str, salt: &[u8], a: &BigUint, b: &BigUint, k: &[u8; 40]) -> [u8; 20] {
    let (hn, hg) = (sha1(&[&n().to_bytes_be()]), sha1(&[&g().to_bytes_be()]));
    let xor: Vec<u8> = hn.iter().zip(hg).map(|(x, y)| x ^ y).collect();
    sha1(&[
        &xor,
        &sha1(&[user.as_bytes()]),
        salt,
        &a.to_bytes_be(),
        &b.to_bytes_be(),
        k,
    ])
}

fn gcm(k: &[u8; 40], bump: u8) -> (Gcm, [u8; 16]) {
    let key = sha512_16(&[b"Pair-Setup-AES-Key", k]);
    let mut iv = sha512_16(&[b"Pair-Setup-AES-IV", k]);
    iv[15] = iv[15].wrapping_add(bump);
    (Gcm::new(&key.into()), iv)
}

pub struct PinSetup {
    user: String,
    salt: [u8; 16],
    v: BigUint,
    b: BigUint,
    pub_b: BigUint,
    key: Option<[u8; 40]>,
}

impl PinSetup {
    /// Step 1: the client names itself; answer with our public value B and the salt.
    pub fn start(user: &str, pin: &str, salt: [u8; 16], b: [u8; 32]) -> Self {
        let (n, g) = (n(), g());
        let x = num(&[&salt, &sha1(&[user.as_bytes(), b":", pin.as_bytes()])]);
        let v = g.modpow(&x, &n);
        let b = BigUint::from_bytes_be(&b);
        let k = num(&[&n.to_bytes_be(), &pad(&g)]);
        let pub_b = (k * &v + g.modpow(&b, &n)) % &n;
        Self {
            user: user.into(),
            salt,
            v,
            b,
            pub_b,
            key: None,
        }
    }

    pub fn salt(&self) -> &[u8] {
        &self.salt
    }

    pub fn public(&self) -> Vec<u8> {
        self.pub_b.to_bytes_be()
    }

    /// Step 2: check the client's proof M1 (fails on a wrong PIN) and return ours.
    pub fn verify(&mut self, a: &[u8], m1: &[u8]) -> Result<[u8; 20]> {
        let n = n();
        let a = BigUint::from_bytes_be(a);
        // Also bounds A to N's size before pad().
        if a == BigUint::ZERO || a >= n {
            bail!("invalid SRP public value");
        }
        let u = num(&[&pad(&a), &pad(&self.pub_b)]);
        let s = (&a * self.v.modpow(&u, &n)).modpow(&self.b, &n);
        let k = session_key(&s);
        let m = proof_m(&self.user, &self.salt, &a, &self.pub_b, &k);
        if m1 != m {
            bail!("wrong PIN");
        }
        self.key = Some(k);
        Ok(sha1(&[&a.to_bytes_be(), &m, &k]))
    }

    /// Step 3: decrypt the client's ed25519 key and send ours, both sealed with the session key.
    pub fn confirm(&self, epk: &[u8], tag: &[u8], ours: &[u8; 32]) -> Result<([u8; 32], [u8; 16])> {
        let Some(k) = &self.key else {
            bail!("pair-setup-pin step 3 before step 2")
        };
        let (Ok(mut theirs), Ok(tag)) = (<[u8; 32]>::try_from(epk), <[u8; 16]>::try_from(tag))
        else {
            bail!("invalid epk or authTag size")
        };
        let (cipher, iv) = gcm(k, 1);
        cipher
            .decrypt_inout_detached(&iv.into(), &[], theirs.as_mut_slice().into(), &tag.into())
            .map_err(|_| anyhow::anyhow!("client key failed authentication"))?;
        let mut out = *ours;
        let (cipher, iv) = gcm(k, 2);
        let tag = cipher
            .encrypt_inout_detached(&iv.into(), &[], out.as_mut_slice().into())
            .map_err(|_| anyhow::anyhow!("encrypting our key"))?;
        Ok((out, tag.into()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Run the client side of SRP against the server: the right PIN pairs and both keys
    /// arrive intact, a wrong PIN is refused.
    #[test]
    fn pin_roundtrip() {
        let (user, pin) = ("AA:BB:CC:DD:EE:FF", "4821");
        let mut server = PinSetup::start(user, pin, [9; 16], [5; 32]);
        let (n, g) = (n(), g());
        let a = BigUint::from_bytes_be(&[3; 32]);
        let pub_a = g.modpow(&a, &n);
        let pub_b = BigUint::from_bytes_be(&server.public());
        let x = num(&[
            server.salt(),
            &sha1(&[user.as_bytes(), b":", pin.as_bytes()]),
        ]);
        let k = num(&[&n.to_bytes_be(), &pad(&g)]);
        let u = num(&[&pad(&pub_a), &pad(&pub_b)]);
        let base = (&pub_b + &n * &k - (&k * g.modpow(&x, &n)) % &n) % &n;
        let key = session_key(&base.modpow(&(&a + &u * &x), &n));
        let m1 = proof_m(user, server.salt(), &pub_a, &pub_b, &key);

        let mut wrong = PinSetup::start(user, "0000", [9; 16], [5; 32]);
        assert!(wrong.verify(&pub_a.to_bytes_be(), &m1).is_err());
        assert!(wrong.verify(&n.to_bytes_be(), &m1).is_err());
        assert!(
            wrong
                .verify(&[&[1u8][..], &[0; 256]].concat(), &m1)
                .is_err()
        );

        let m2 = server.verify(&pub_a.to_bytes_be(), &m1).unwrap();
        assert_eq!(m2, sha1(&[&pub_a.to_bytes_be(), &m1, &key]));

        let client_pk = [7u8; 32];
        let (cipher, iv) = gcm(&key, 1);
        let mut epk = client_pk;
        let tag: [u8; 16] = cipher
            .encrypt_inout_detached(&iv.into(), &[], epk.as_mut_slice().into())
            .unwrap()
            .into();
        let (mut ours, our_tag) = server.confirm(&epk, &tag, &[1; 32]).unwrap();
        let (cipher, iv) = gcm(&key, 2);
        cipher
            .decrypt_inout_detached(&iv.into(), &[], ours.as_mut_slice().into(), &our_tag.into())
            .unwrap();
        assert_eq!(ours, [1; 32]);
        epk[0] ^= 1;
        assert!(server.confirm(&epk, &tag, &[1; 32]).is_err());
    }
}
