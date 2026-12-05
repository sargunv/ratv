//! Pure-Rust HAP SRP-6a (RFC 5054 3072-bit, SHA-512), Pair-Setup (M1–M6), and Pair-Verify (M1–M4).

use curve25519_dalek::montgomery::MontgomeryPoint;
use ed25519_dalek::{Signature, Signer, SigningKey, Verifier, VerifyingKey};
use hkdf::Hkdf;
use num_bigint::BigUint;
use rand::Rng;
use sha2::{Digest, Sha512};
use uuid::Uuid;

use crate::tlv8::{TlvTag, check_tlv_error, read_tlv, write_tlv};
use crate::{Error, HapCipher, HapCredentials, Result};

/// RFC 5054 3072-bit SRP safe prime N (384 bytes), generator g = 5.
const PRIME_3072_HEX: &str = "\
FFFFFFFFFFFFFFFFC90FDAA22168C234C4C6628B80DC1CD129024E088A67CC74\
020BBEA63B139B22514A08798E3404DDEF9519B3CD3A431B302B0A6DF25F1437\
4FE1356D6D51C245E485B576625E7EC6F44C42E9A637ED6B0BFF5CB6F406B7ED\
EE386BFB5A899FA5AE9F24117C4B1FE649286651ECE45B3DC2007CB8A163BF05\
98DA48361C55D39A69163FA8FD24CF5F83655D23DCA3AD961C62F356208552BB\
9ED529077096966D670C354E4ABC9804F1746C08CA18217C32905E462E36CE3B\
E39E772C180E86039B2783A2EC07A28FB5C55DF06F4C52C9DE2BCBF695581718\
3995497CEA956AE515D2261898FA051015728E5A8AAAC42DAD33170D04507A33\
A85521ABDF1CBA64ECFB850458DBEF0A8AEA71575D060C7DB3970F85A6E1E4C7\
ABF5AE8CDB0933D71E8C94E04A25619DCEE3D2261AD2EE6BF12FFA06D98A0864\
D87602733EC86A64521F2B18177B200CBBE117577A615D6C770988C0BAD946E2\
08E24FA074E5AB3143DB5BFCE0FD108E4B82D120A93AD2CAFFFFFFFFFFFFFFFF";

const PRIME_LEN: usize = 384;

/// HKDF-SHA512 key derivation (32-byte output) used across HAP Pair-Setup,
/// Pair-Verify, Companion, and AirPlay 2 channels.
pub fn hkdf_sha512(salt: &[u8], info: &[u8], shared_secret: &[u8]) -> [u8; 32] {
    let hk = Hkdf::<Sha512>::new(Some(salt), shared_secret);
    let mut okm = [0u8; 32];
    hk.expand(info, &mut okm)
        .expect("32-byte HKDF-SHA512 expand never fails");
    okm
}

fn pad_to_prime(val: &BigUint) -> Vec<u8> {
    let raw = val.to_bytes_be();
    if raw.len() >= PRIME_LEN {
        return raw;
    }
    let mut out = vec![0u8; PRIME_LEN - raw.len()];
    out.extend_from_slice(&raw);
    out
}

fn sha512_concat(parts: &[&[u8]]) -> [u8; 64] {
    let mut h = Sha512::new();
    for p in parts {
        h.update(p);
    }
    let out = h.finalize();
    let mut arr = [0u8; 64];
    arr.copy_from_slice(&out);
    arr
}

/// Core SRP-6a 3072-bit client calculation (matches Apple HAP & `srptools`).
#[derive(Debug, Clone)]
pub struct SrpClient {
    /// Client ephemeral public key `A` (big-endian bytes).
    pub public_a: Vec<u8>,
    /// Derived 64-byte SRP session key `K = H(S)`.
    pub session_key_k: [u8; 64],
    /// Client proof `M1`.
    pub client_proof_m1: [u8; 64],
    /// Expected server proof `M2`.
    pub server_proof_m2: [u8; 64],
}

impl SrpClient {
    /// Compute SRP-6a client public value, session key, and proofs `M1`/`M2`.
    pub fn compute(
        username: &str,
        password: &str,
        client_private: &[u8],
        server_public_b: &[u8],
        salt: &[u8],
    ) -> Result<Self> {
        let n = BigUint::from_bytes_be(&hex::decode(PRIME_3072_HEX)?);
        let g = BigUint::from(5u32);
        let a = BigUint::from_bytes_be(client_private);
        let b_pub = BigUint::from_bytes_be(server_public_b);
        if &b_pub % &n == BigUint::from(0u32) {
            return Err(Error::Srp("invalid server public key B == 0 mod N".into()));
        }

        // k = H(N | PAD(g))
        let n_bytes = n.to_bytes_be();
        let g_pad = pad_to_prime(&g);
        let k = BigUint::from_bytes_be(&sha512_concat(&[&n_bytes, &g_pad]));

        // A = g^a mod N
        let a_pub = g.modpow(&a, &n);
        let a_bytes = a_pub.to_bytes_be();

        // u = H(PAD(A) | PAD(B))
        let a_pad = pad_to_prime(&a_pub);
        let b_pad = pad_to_prime(&b_pub);
        let u = BigUint::from_bytes_be(&sha512_concat(&[&a_pad, &b_pad]));
        if u == BigUint::from(0u32) {
            return Err(Error::Srp("invalid scrambling parameter u == 0".into()));
        }

        // x = H(s | H(I | ":" | P))
        let inner = sha512_concat(&[username.as_bytes(), b":", password.as_bytes()]);
        let x = BigUint::from_bytes_be(&sha512_concat(&[salt, &inner]));

        // v = g^x mod N
        let v = g.modpow(&x, &n);

        // S = (B - k * v)^(a + u * x) mod N
        let kv = (&k * &v) % &n;
        let base = if b_pub >= kv {
            &b_pub - &kv
        } else {
            &b_pub + &n - &kv
        };
        let exp = &a + (&u * &x);
        let s = base.modpow(&exp, &n);

        // K = H(S)
        let k_hash = sha512_concat(&[&s.to_bytes_be()]);

        // M1 = H(H(N) XOR H(g) | H(I) | s | A | B | K)
        let h_n = sha512_concat(&[&n_bytes]);
        let h_g = sha512_concat(&[&g.to_bytes_be()]);
        let mut h_xor = [0u8; 64];
        for i in 0..64 {
            h_xor[i] = h_n[i] ^ h_g[i];
        }
        let h_u = sha512_concat(&[username.as_bytes()]);
        let b_bytes = b_pub.to_bytes_be();
        let m1 = sha512_concat(&[&h_xor, &h_u, salt, &a_bytes, &b_bytes, &k_hash]);

        // M2 = H(A | M1 | K)
        let m2 = sha512_concat(&[&a_bytes, &m1, &k_hash]);

        Ok(Self {
            public_a: a_bytes,
            session_key_k: k_hash,
            client_proof_m1: m1,
            server_proof_m2: m2,
        })
    }
}

/// Stateful HAP Pair-Setup (M1–M6) controller.
pub struct PairSetupState {
    pairing_id: Vec<u8>,
    signing_key: SigningKey,
    srp_key: Option<[u8; 64]>,
    encrypt_key: Option<[u8; 32]>,
}

impl PairSetupState {
    /// Generate fresh client Ed25519 identity and pairing UUID for a new Pair-Setup handshake.
    pub fn new() -> Self {
        let mut ltsk = [0u8; 32];
        rand::rng().fill_bytes(&mut ltsk);
        let signing_key = SigningKey::from_bytes(&ltsk);
        let pairing_id = Uuid::new_v4().to_string().into_bytes();
        Self {
            pairing_id,
            signing_key,
            srp_key: None,
            encrypt_key: None,
        }
    }

    /// M1 payload (`Method=PairSetup`, `SeqNo=1`).
    pub fn m1_tlv(&self) -> Vec<u8> {
        write_tlv([
            (TlvTag::Method, &[0x00u8][..]),
            (TlvTag::SeqNo, &[0x01u8][..]),
        ])
    }

    /// Process M2 TLV and build M3 TLV (`SeqNo=3`, `PublicKey=A`, `Proof=M1`).
    pub fn process_m2_build_m3(&mut self, m2_tlv: &[u8], pin: &str) -> Result<(Vec<u8>, [u8; 64])> {
        let tlv = read_tlv(m2_tlv)?;
        check_tlv_error(&tlv)?;
        let salt = tlv
            .get(&TlvTag::Salt.as_u8())
            .ok_or(Error::MissingField("M2 Salt"))?;
        let server_pub = tlv
            .get(&TlvTag::PublicKey.as_u8())
            .ok_or(Error::MissingField("M2 PublicKey"))?;

        let srp = SrpClient::compute(
            "Pair-Setup",
            pin.trim(),
            self.signing_key.as_bytes(),
            server_pub,
            salt,
        )?;
        self.srp_key = Some(srp.session_key_k);
        let m3 = write_tlv([
            (TlvTag::SeqNo, &[0x03u8][..]),
            (TlvTag::PublicKey, srp.public_a.as_slice()),
            (TlvTag::Proof, srp.client_proof_m1.as_slice()),
        ]);
        Ok((m3, srp.server_proof_m2))
    }

    /// Verify M4 TLV (`Proof == M2`) and build M5 TLV (`SeqNo=5`, `EncryptedData`).
    ///
    /// Pass `name_tlv_payload` when the peer expects a `TlvTag::Name` (`0x11`)
    /// sub-TLV (for example, Companion Link's OPACK-encoded `{"name": ...}` dict).
    pub fn process_m4_build_m5(
        &mut self,
        m4_tlv: &[u8],
        expected_m2: &[u8; 64],
        name_tlv_payload: Option<&[u8]>,
    ) -> Result<Vec<u8>> {
        let tlv = read_tlv(m4_tlv)?;
        check_tlv_error(&tlv)?;
        let proof = tlv
            .get(&TlvTag::Proof.as_u8())
            .ok_or(Error::MissingField("M4 Proof"))?;
        if proof.as_slice() != expected_m2 {
            return Err(Error::Srp(
                "M4 server proof mismatch (wrong PIN?)".to_string(),
            ));
        }

        let srp_key = self
            .srp_key
            .ok_or(Error::InvalidState("SRP key not initialized before M4"))?;
        let ios_device_x = hkdf_sha512(
            b"Pair-Setup-Controller-Sign-Salt",
            b"Pair-Setup-Controller-Sign-Info",
            &srp_key,
        );
        let enc_key = hkdf_sha512(
            b"Pair-Setup-Encrypt-Salt",
            b"Pair-Setup-Encrypt-Info",
            &srp_key,
        );
        self.encrypt_key = Some(enc_key);

        let pub_bytes = self.signing_key.verifying_key().to_bytes();
        let mut device_info = Vec::with_capacity(32 + self.pairing_id.len() + 32);
        device_info.extend_from_slice(&ios_device_x);
        device_info.extend_from_slice(&self.pairing_id);
        device_info.extend_from_slice(&pub_bytes);
        let sig: Signature = self.signing_key.sign(&device_info);
        let sig_bytes = sig.to_bytes();

        let mut inner_entries: Vec<(TlvTag, &[u8])> = vec![
            (TlvTag::Identifier, self.pairing_id.as_slice()),
            (TlvTag::PublicKey, &pub_bytes),
            (TlvTag::Signature, &sig_bytes),
        ];
        if let Some(name_bytes) = name_tlv_payload {
            inner_entries.push((TlvTag::Name, name_bytes));
        }
        let inner_tlv = write_tlv(inner_entries);

        let mut cipher = HapCipher::new_8byte_nonce(enc_key, enc_key);
        let encrypted = cipher.encrypt_with_nonce(&inner_tlv, b"PS-Msg05", &[])?;
        Ok(write_tlv([
            (TlvTag::SeqNo, &[0x05u8][..]),
            (TlvTag::EncryptedData, encrypted.as_slice()),
        ]))
    }

    /// Process M6 TLV and return persistent [`HapCredentials`].
    pub fn process_m6(&self, m6_tlv: &[u8]) -> Result<HapCredentials> {
        let tlv = read_tlv(m6_tlv)?;
        check_tlv_error(&tlv)?;
        let encrypted = tlv
            .get(&TlvTag::EncryptedData.as_u8())
            .ok_or(Error::MissingField("M6 EncryptedData"))?;
        let enc_key = self
            .encrypt_key
            .ok_or(Error::InvalidState("Pair-Setup encrypt key missing"))?;
        let mut cipher = HapCipher::new_8byte_nonce(enc_key, enc_key);
        let decrypted = cipher.decrypt_with_nonce(encrypted, b"PS-Msg06", &[])?;
        let inner = read_tlv(&decrypted)?;
        check_tlv_error(&inner)?;

        let atv_id = inner
            .get(&TlvTag::Identifier.as_u8())
            .ok_or(Error::MissingField("M6 device Identifier"))?
            .clone();
        let atv_pub = inner
            .get(&TlvTag::PublicKey.as_u8())
            .ok_or(Error::MissingField("M6 device PublicKey"))?;
        let ltpk: [u8; 32] = atv_pub
            .as_slice()
            .try_into()
            .map_err(|_| Error::InvalidLength {
                field: "M6 device PublicKey",
                expected: 32,
                actual: atv_pub.len(),
            })?;

        Ok(HapCredentials {
            ltpk,
            ltsk: *self.signing_key.as_bytes(),
            atv_id,
            client_id: self.pairing_id.clone(),
        })
    }
}

impl Default for PairSetupState {
    fn default() -> Self {
        Self::new()
    }
}

/// Stateful HAP Pair-Verify (M1–M4) session establishing an X25519 shared secret.
pub struct PairVerifyState {
    ephemeral_secret: [u8; 32],
    ephemeral_public: [u8; 32],
    shared_secret: Option<[u8; 32]>,
}

impl PairVerifyState {
    /// Generate an ephemeral X25519 keypair for a new Pair-Verify handshake.
    pub fn new() -> Self {
        let mut secret = [0u8; 32];
        rand::rng().fill_bytes(&mut secret);
        let public = MontgomeryPoint::mul_base_clamped(secret).to_bytes();
        Self {
            ephemeral_secret: secret,
            ephemeral_public: public,
            shared_secret: None,
        }
    }

    /// Build the M1 TLV payload (`SeqNo=1`, ephemeral X25519 `PublicKey`).
    pub fn m1_tlv(&self) -> Vec<u8> {
        write_tlv([
            (TlvTag::SeqNo, &[0x01u8][..]),
            (TlvTag::PublicKey, &self.ephemeral_public[..]),
        ])
    }

    /// Process M2 TLV, verify the peer's Ed25519 signature, and return M3 TLV.
    pub fn process_m2_build_m3(
        &mut self,
        m2_tlv: &[u8],
        creds: &HapCredentials,
    ) -> Result<Vec<u8>> {
        let tlv = read_tlv(m2_tlv)?;
        check_tlv_error(&tlv)?;
        let server_pub_vec = tlv
            .get(&TlvTag::PublicKey.as_u8())
            .ok_or(Error::MissingField("Pair-Verify M2 PublicKey"))?;
        let server_pub: [u8; 32] =
            server_pub_vec
                .as_slice()
                .try_into()
                .map_err(|_| Error::InvalidLength {
                    field: "Pair-Verify M2 PublicKey",
                    expected: 32,
                    actual: server_pub_vec.len(),
                })?;
        let encrypted = tlv
            .get(&TlvTag::EncryptedData.as_u8())
            .ok_or(Error::MissingField("Pair-Verify M2 EncryptedData"))?;

        let shared = MontgomeryPoint(server_pub)
            .mul_clamped(self.ephemeral_secret)
            .to_bytes();
        self.shared_secret = Some(shared);

        let verify_key = hkdf_sha512(
            b"Pair-Verify-Encrypt-Salt",
            b"Pair-Verify-Encrypt-Info",
            &shared,
        );
        let mut cipher = HapCipher::new_8byte_nonce(verify_key, verify_key);
        let decrypted = cipher.decrypt_with_nonce(encrypted, b"PV-Msg02", &[])?;
        let inner = read_tlv(&decrypted)?;
        check_tlv_error(&inner)?;

        let identifier = inner
            .get(&TlvTag::Identifier.as_u8())
            .ok_or(Error::MissingField("PV-Msg02 Identifier"))?;
        let signature_vec = inner
            .get(&TlvTag::Signature.as_u8())
            .ok_or(Error::MissingField("PV-Msg02 Signature"))?;

        if identifier.as_slice() != creds.atv_id.as_slice() {
            return Err(Error::DeviceIdMismatch);
        }

        let mut verify_info = Vec::with_capacity(32 + identifier.len() + 32);
        verify_info.extend_from_slice(&server_pub);
        verify_info.extend_from_slice(identifier);
        verify_info.extend_from_slice(&self.ephemeral_public);

        let verifying_key = VerifyingKey::from_bytes(&creds.ltpk)
            .map_err(|e| Error::Signature(format!("invalid stored device LTPK: {e}")))?;
        let sig_bytes: [u8; 64] =
            signature_vec
                .as_slice()
                .try_into()
                .map_err(|_| Error::InvalidLength {
                    field: "PV-Msg02 Signature",
                    expected: 64,
                    actual: signature_vec.len(),
                })?;
        verifying_key
            .verify(&verify_info, &Signature::from_bytes(&sig_bytes))
            .map_err(|e| Error::Signature(format!("PV-Msg02 signature invalid: {e}")))?;

        let mut client_info = Vec::with_capacity(32 + creds.client_id.len() + 32);
        client_info.extend_from_slice(&self.ephemeral_public);
        client_info.extend_from_slice(&creds.client_id);
        client_info.extend_from_slice(&server_pub);

        let signing_key = SigningKey::from_bytes(&creds.ltsk);
        let client_sig = signing_key.sign(&client_info).to_bytes();

        let m3_inner = write_tlv([
            (TlvTag::Identifier, creds.client_id.as_slice()),
            (TlvTag::Signature, &client_sig[..]),
        ]);
        let m3_encrypted = cipher.encrypt_with_nonce(&m3_inner, b"PV-Msg03", &[])?;
        Ok(write_tlv([
            (TlvTag::SeqNo, &[0x03u8][..]),
            (TlvTag::EncryptedData, m3_encrypted.as_slice()),
        ]))
    }

    /// Derive `(output_key, input_key)` for a transport channel using HKDF-SHA512.
    pub fn derive_keys(
        &self,
        salt: &[u8],
        output_info: &[u8],
        input_info: &[u8],
    ) -> Result<([u8; 32], [u8; 32])> {
        let shared = self.shared_secret.ok_or(Error::InvalidState(
            "Pair-Verify shared secret not established",
        ))?;
        Ok((
            hkdf_sha512(salt, output_info, &shared),
            hkdf_sha512(salt, input_info, &shared),
        ))
    }
}

impl Default for PairVerifyState {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn srp6a_3072_matches_srptools_reference_vector() {
        let priv_bytes =
            hex::decode("0102030405060708090a0b0c0d0e0f101112131415161718191a1b1c1d1e1f20")
                .unwrap();
        let salt = hex::decode("aabbccddeeff00112233445566778899").unwrap();
        let n = BigUint::from_bytes_be(&hex::decode(PRIME_3072_HEX).unwrap());
        let g = BigUint::from(5u32);
        let b_priv =
            BigUint::from_bytes_be(&hex::decode("123456789abcdef0123456789abcdef0").unwrap());
        let b_pub = g.modpow(&b_priv, &n).to_bytes_be();

        let srp = SrpClient::compute("Pair-Setup", "1234", &priv_bytes, &b_pub, &salt).unwrap();
        assert_eq!(srp.public_a.len(), 384);
        assert!(hex::encode(&srp.public_a).starts_with("bc0e7cf5dc3babf67dcedbb3b140aacc"));
        assert_eq!(
            hex::encode(srp.session_key_k),
            "711b22e54ea3c053f1468ab2bfffff1715ea35c9d4de58f7fe8965282b654cf1f5ad7ebbbf0e7145a129e8dea01d0134aa5c6af2abf6dee9e6c4b6fd50ac2271"
        );
        assert_eq!(
            hex::encode(srp.client_proof_m1),
            "d726bad303cf79caf2c9f6eff85126ef676c9e7367103c5d11225d93443136d15cb9cf9027b2912673b7f41518401bbc81b672248c0cb6724603663951195868"
        );
        assert_eq!(
            hex::encode(srp.server_proof_m2),
            "675cbf2f042cbb8f366e7e976a3caa81b115d787aadc263deff10d7d5cf3835e87f8fae2303ca249d19ceb4686e4c0c916309c6316fd3bec45fa68dc39f597f8"
        );
    }
}
