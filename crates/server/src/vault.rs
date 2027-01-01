//! Server-side password vault. One ML-KEM-768 encapsulation per record.
//! Serialize only version, encapsulation, nonce and authenticated ciphertext.
use ml_kem::{
    ml_kem_768::{Ciphertext, DecapsulationKey},
    Decapsulate, Encapsulate,
};
use ring::{
    aead::{Aad, LessSafeKey, Nonce, UnboundKey, AES_256_GCM},
    rand::{SecureRandom, SystemRandom},
};

const FORMAT: &[u8] = b"PDV1";
fn key(secret: &[u8]) -> Option<LessSafeKey> {
    Some(LessSafeKey::new(
        UnboundKey::new(&AES_256_GCM, secret).ok()?,
    ))
}

/// Bind each encrypted record to the authenticated owner, device code and fingerprint.
#[must_use]
pub fn seal(seed: &[u8; 64], aad: &[u8], plain: &[u8]) -> Option<Vec<u8>> {
    let dk = DecapsulationKey::from_seed((*seed).into());
    let (enc, secret) = dk.encapsulation_key().encapsulate();
    let mut nonce = [0; 12];
    SystemRandom::new().fill(&mut nonce).ok()?;
    let mut payload = plain.to_vec();
    key(&secret)?
        .seal_in_place_append_tag(
            Nonce::assume_unique_for_key(nonce),
            Aad::from(aad),
            &mut payload,
        )
        .ok()?;
    Some([FORMAT, &enc, &nonce, &payload].concat())
}

/// Return no plaintext on an unknown version, malformed record or authentication failure.
#[must_use]
pub fn open(seed: &[u8; 64], aad: &[u8], boxed: &[u8]) -> Option<Vec<u8>> {
    let (enc, rest) = boxed
        .strip_prefix(FORMAT)?
        .split_at_checked(Ciphertext::default().len())?;
    let (nonce, body) = rest.split_at_checked(12)?;
    let dk = DecapsulationKey::from_seed((*seed).into());
    let secret = dk.decapsulate(&Ciphertext::try_from(enc).ok()?);
    let mut buf = body.to_vec();
    let plain = key(&secret)?
        .open_in_place(
            Nonce::try_assume_unique_for_key(nonce).ok()?,
            Aad::from(aad),
            &mut buf,
        )
        .ok()?;
    Some(plain.to_vec())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    #[allow(clippy::unwrap_used)]
    fn records_are_randomized_and_bound_to_owner_and_device() {
        let seed = [7; 64];
        let mut c = seal(&seed, b"user/device", b"test secret").unwrap();
        assert_ne!(
            Some(&c),
            seal(&seed, b"user/device", b"test secret").as_ref()
        );
        assert_eq!(
            open(&seed, b"user/device", &c).as_deref(),
            Some(b"test secret".as_slice())
        );
        assert!(open(&seed, b"other/device", &c).is_none());
        assert!(open(&[1; 64], b"user/device", &c).is_none());
        assert!(open(&seed, b"user/device", FORMAT).is_none());
        c.pop();
        assert!(open(&seed, b"user/device", &c).is_none());
    }
}
