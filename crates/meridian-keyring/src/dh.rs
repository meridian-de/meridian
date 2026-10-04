//! Diffie-Hellman over the IETF MODP groups, as the Secret Service's
//! dh-ietf1024 sessions and the prompter's secret exchange use it, and the
//! AES-128-CBC both then encrypt secrets with. Constant time in the
//! private key, through crypto-bigint.

use aes::Aes128;
use cbc::cipher::{BlockModeDecrypt, BlockModeEncrypt, KeyIvInit, block_padding::Pkcs7};
use crypto_bigint::{
    Odd, Uint,
    modular::{FixedMontyForm, FixedMontyParams},
};
use hkdf::Hkdf;
use sha2::Sha256;
use zeroize::{Zeroize, Zeroizing};

use crate::{crypto, sys::Locked};

/// RFC 2409 6.2, the Second Oakley Group.
pub const MODP_1024: &str = "FFFFFFFFFFFFFFFFC90FDAA22168C234C4C6628B80DC1CD129024E088A67CC74\
     020BBEA63B139B22514A08798E3404DDEF9519B3CD3A431B302B0A6DF25F1437\
     4FE1356D6D51C245E485B576625E7EC6F44C42E9A637ED6B0BFF5CB6F406B7ED\
     EE386BFB5A899FA5AE9F24117C4B1FE649286651ECE65381FFFFFFFFFFFFFFFF";

/// RFC 3526 2, group 5.
pub const MODP_1536: &str = "FFFFFFFFFFFFFFFFC90FDAA22168C234C4C6628B80DC1CD129024E088A67CC74\
     020BBEA63B139B22514A08798E3404DDEF9519B3CD3A431B302B0A6DF25F1437\
     4FE1356D6D51C245E485B576625E7EC6F44C42E9A637ED6B0BFF5CB6F406B7ED\
     EE386BFB5A899FA5AE9F24117C4B1FE649286651ECE45B3DC2007CB8A163BF05\
     98DA48361C55D39A69163FA8FD24CF5F83655D23DCA3AD961C62F356208552BB\
     9ED529077096966D670C354E4ABC9804F1746C08CA237327FFFFFFFFFFFFFFFF";

pub const AES_KEY_LEN: usize = 16;
pub const IV_LEN: usize = 16;

/// A public key from the other side that is no key: 0, 1, p - 1 or
/// beyond the group.
#[derive(Debug, thiserror::Error, PartialEq, Eq)]
#[error("the peer's public key is not in the group")]
pub struct BadPeer;

/// Ciphertext that does not decrypt to padded plaintext.
#[derive(Debug, thiserror::Error, PartialEq, Eq)]
#[error("the secret does not decrypt")]
pub struct BadCiphertext;

/// One side's key pair in the group whose prime `hex` is.
pub struct KeyPair<const LIMBS: usize> {
    params: FixedMontyParams<LIMBS>,
    private: Zeroizing<Uint<LIMBS>>,
    public: Uint<LIMBS>,
}

impl<const LIMBS: usize> KeyPair<LIMBS> {
    pub fn generate(prime_hex: &str) -> Self {
        let mut bytes = Zeroizing::new(vec![0; Uint::<LIMBS>::BYTES]);
        loop {
            crypto::fill_random(&mut bytes);
            // Below 2^(bits - 1), so below p, as the other implementations
            // of this protocol pick it.
            bytes[0] &= 0x7F;
            let private = Zeroizing::new(Uint::<LIMBS>::from_be_slice(&bytes));
            if !bool::from(private.is_zero()) {
                return Self::with_private(prime_hex, private);
            }
        }
    }

    fn with_private(prime_hex: &str, private: Zeroizing<Uint<LIMBS>>) -> Self {
        let prime = Uint::<LIMBS>::from_be_hex(prime_hex);
        let params =
            FixedMontyParams::new_vartime(Odd::new(prime).expect("the MODP primes are odd"));
        let base = FixedMontyForm::new(&Uint::from_u8(2), &params);
        let public = base.pow(&*private).retrieve();
        Self {
            params,
            private,
            public,
        }
    }

    /// The public key, big endian with no leading zeros.
    pub fn public(&self) -> Vec<u8> {
        let bytes = self.public.to_be_bytes();
        let start = bytes
            .iter()
            .position(|&byte| byte != 0)
            .unwrap_or(bytes.len());
        bytes[start..].to_vec()
    }

    /// The shared secret with the peer whose public key is `peer`, big
    /// endian and as long as the prime.
    pub fn shared(&self, peer: &[u8]) -> Result<Locked, BadPeer> {
        let width = Uint::<LIMBS>::BYTES;
        let start = peer
            .iter()
            .position(|&byte| byte != 0)
            .unwrap_or(peer.len());
        let peer = &peer[start..];
        if peer.len() > width {
            return Err(BadPeer);
        }
        let mut padded = vec![0; width];
        padded[width - peer.len()..].copy_from_slice(peer);
        let peer = Uint::<LIMBS>::from_be_slice(&padded);
        let prime = self.params.modulus().get();
        let one = Uint::<LIMBS>::ONE;
        if peer <= one || peer >= prime.wrapping_sub(&one) {
            return Err(BadPeer);
        }
        let shared = Zeroizing::new(
            FixedMontyForm::new(&peer, &self.params)
                .pow(&*self.private)
                .retrieve(),
        );
        let mut bytes = shared.to_be_bytes();
        let locked = Locked::from_slice(bytes.as_ref());
        bytes.as_mut().zeroize();
        Ok(locked)
    }
}

/// The AES key both sides take from their shared secret: HKDF-SHA256, no
/// salt, no info.
pub fn aes_key(shared: &[u8]) -> Locked {
    let mut key = Locked::new(AES_KEY_LEN);
    Hkdf::<Sha256>::new(None, shared)
        .expand(&[], &mut key)
        .expect("16 bytes are within HKDF's length");
    key
}

/// `plaintext` encrypted under `key` with a fresh IV: the IV and the
/// ciphertext.
pub fn encrypt(key: &[u8], plaintext: &[u8]) -> ([u8; IV_LEN], Vec<u8>) {
    let iv: [u8; IV_LEN] = crypto::random();
    let padded = (plaintext.len() / 16 + 1) * 16;
    let mut buffer = Locked::new(padded);
    buffer[..plaintext.len()].copy_from_slice(plaintext);
    let ciphertext = cbc::Encryptor::<Aes128>::new_from_slices(key, &iv)
        .expect("a 16 byte key and IV")
        .encrypt_padded::<Pkcs7>(&mut buffer, plaintext.len())
        .expect("the buffer has room for the padding")
        .to_vec();
    (iv, ciphertext)
}

pub fn decrypt(key: &[u8], iv: &[u8], ciphertext: &[u8]) -> Result<Locked, BadCiphertext> {
    let decryptor =
        cbc::Decryptor::<Aes128>::new_from_slices(key, iv).map_err(|_| BadCiphertext)?;
    let mut buffer = Locked::from_slice(ciphertext);
    let len = decryptor
        .decrypt_padded::<Pkcs7>(&mut buffer)
        .map_err(|_| BadCiphertext)?
        .len();
    buffer.truncate(len);
    Ok(buffer)
}

/// The group the Secret Service's dh-ietf1024 sessions use.
pub type Modp1024 = KeyPair<{ 1024 / 64 }>;
/// The group the prompter's secret exchange uses.
pub type Modp1536 = KeyPair<{ 1536 / 64 }>;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn both_sides_reach_the_same_key() {
        let one = Modp1024::generate(MODP_1024);
        let other = Modp1024::generate(MODP_1024);
        let shared = one.shared(&other.public()).unwrap();
        assert_eq!(shared.len(), 128);
        assert_eq!(&*shared, &*other.shared(&one.public()).unwrap());
        let one = Modp1536::generate(MODP_1536);
        let other = Modp1536::generate(MODP_1536);
        assert_eq!(
            &*one.shared(&other.public()).unwrap(),
            &*other.shared(&one.public()).unwrap()
        );
    }

    #[test]
    fn the_1024_bit_group_matches_python() {
        // pow(2, x, p) and pow(pow(2, 12345678901234567890, p), x, p) in
        // Python, with x = 0x0123456789abcdef << 500 | 0xfeedface.
        let mut private = Uint::<16>::from_u64(0x0123_4567_89ab_cdef).shl(500);
        private = private.bitor(&Uint::from_u64(0xfeed_face));
        let pair = Modp1024::with_private(MODP_1024, Zeroizing::new(private));
        assert_eq!(crate::crypto::tests::hex(&pair.public()), PUBLIC);
        let peer = Modp1024::with_private(
            MODP_1024,
            Zeroizing::new(Uint::from_u64(12_345_678_901_234_567_890)),
        );
        assert_eq!(
            crate::crypto::tests::hex(&pair.shared(&peer.public()).unwrap()),
            SHARED
        );
    }

    const PUBLIC: &str = "691ab3cefacdefc36942f06caff9b4031b26b864970a1be013489924fd3a4c9e\
        0f959b4e34d7e154870865feca050b584f5148613bcbc8f3af840f6f86b4af20\
        373d4f9e95feadd5773a39dfe5e5695f8afafa4cf058cf20eb75f4520ad1373d\
        2bd09c13ad96e1963f5a508826fe7d76141b0b7eb6f030e0b6d4efd8077662b0";
    const SHARED: &str = "afc02ffcca1212e325ef38f7430cfaa8fcb60db63b7042892acdac6b0c90dffb\
        2c16a81b26be5f6a1eff1c020c19faa326f937f47f26e7e4ea30a16d52578c81\
        8d8b43cfa6eca246bc9e1478e6136217aa2d67991f24d3a4dd5f6accf18dc2ec\
        f534d49031afe790320d7a640469116b642bf35b2b0d7250cbbb145cb81ef554";

    #[test]
    fn keys_outside_the_group_are_refused() {
        let pair = Modp1024::generate(MODP_1024);
        let prime = Uint::<16>::from_be_hex(MODP_1024).to_be_bytes();
        let less_one = Uint::<16>::from_be_hex(MODP_1024)
            .wrapping_sub(&Uint::ONE)
            .to_be_bytes();
        for peer in [&[][..], &[0], &[1], &prime[..], &less_one[..], &[0xFF; 129]] {
            assert_eq!(pair.shared(peer).unwrap_err(), BadPeer, "{peer:?}");
        }
        assert!(pair.shared(&[2]).is_ok());
    }

    #[test]
    fn the_aes_key_matches_rfc_5869() {
        // Test case 3: SHA-256 with no salt and no info, cut to 16 bytes.
        let key = aes_key(&[0x0b; 22]);
        assert_eq!(
            crate::crypto::tests::hex(&key),
            "8da4e775a563c18f715f802a063c5a31"
        );
    }

    #[test]
    fn aes_cbc_matches_sp_800_38a() {
        // F.2.1 CBC-AES128.Encrypt, the first block, which PKCS#7 follows
        // with a block of padding.
        let key = hex_bytes("2b7e151628aed2a6abf7158809cf4f3c");
        let iv = hex_bytes("000102030405060708090a0b0c0d0e0f");
        let plaintext = hex_bytes("6bc1bee22e409f96e93d7e117393172a");
        let mut buffer = plaintext.clone();
        buffer.resize(32, 0);
        let ciphertext = cbc::Encryptor::<Aes128>::new_from_slices(&key, &iv)
            .unwrap()
            .encrypt_padded::<Pkcs7>(&mut buffer, 16)
            .unwrap()
            .to_vec();
        assert_eq!(
            crate::crypto::tests::hex(&ciphertext[..16]),
            "7649abac8119b246cee98e9b12e9197d"
        );
        assert_eq!(&*decrypt(&key, &iv, &ciphertext).unwrap(), &plaintext[..]);
    }

    #[test]
    fn secrets_round_trip_and_bad_padding_is_refused() {
        let key = [7; 16];
        let (iv, ciphertext) = encrypt(&key, b"hunter2");
        assert_eq!(ciphertext.len(), 16);
        assert_eq!(&*decrypt(&key, &iv, &ciphertext).unwrap(), b"hunter2");
        assert_eq!(
            decrypt(&key, &iv, &ciphertext[..8]).unwrap_err(),
            BadCiphertext
        );
    }

    fn hex_bytes(hex: &str) -> Vec<u8> {
        (0..hex.len())
            .step_by(2)
            .map(|at| u8::from_str_radix(&hex[at..at + 2], 16).unwrap())
            .collect()
    }
}
