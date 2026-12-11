//! The authenticity of InPost's calls to the Merchant API: SHA256withRSA over
//! `base64(base64(sha256(body)),merchant_external_id,x-public-key-ver,x-signature-timestamp)`,
//! with the merchant's public key of that version, signed at most 240 seconds ago.

use std::collections::HashMap;
use std::sync::{Mutex, PoisonError};

use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use laravel::time::Timestamp;
use ring::digest::{SHA256, digest};
use ring::signature::{RSA_PKCS1_2048_8192_SHA256, UnparsedPublicKey};

use crate::config::InPostPay;
use crate::operator::{self, SigningKey};

pub const MAX_AGE_SECONDS: i64 = 240;

/// Keys by API, client and version, with when they were fetched.
static KEYS: Mutex<Option<HashMap<String, (SigningKey, Timestamp)>>> = Mutex::new(None);

/// The signature headers of a call, and the body exactly as it was sent.
pub struct Signed<'a> {
    pub body: &'a [u8],
    pub signature: &'a str,
    pub timestamp: &'a str,
    pub version: &'a str,
    pub key_hash: &'a str,
}

#[derive(Debug, PartialEq, Eq)]
pub enum Rejection {
    Stale,
    UnknownKey,
    KeyHash,
    OtherMerchant,
    Signature,
}

impl Rejection {
    pub fn describe(&self) -> &'static str {
        match self {
            Self::Stale => "The signature timestamp is missing or older than 240 seconds.",
            Self::UnknownKey => "The signing key version is unknown.",
            Self::KeyHash => "The public key hash does not match.",
            Self::OtherMerchant => "The signing key belongs to another merchant.",
            Self::Signature => "The signature does not match the request.",
        }
    }
}

/// The text InPost signs for a body.
pub fn message(body: &[u8], merchant_external_id: &str, version: &str, timestamp: &str) -> String {
    let digest = STANDARD.encode(digest(&SHA256, body));

    STANDARD.encode(format!("{digest},{merchant_external_id},{version},{timestamp}"))
}

/// Whether the `x-public-key-hash` header names this key, as hex or base64 SHA-256.
pub fn hash_matches(public_key_base64: &str, given: &str) -> bool {
    let hash = digest(&SHA256, public_key_base64.as_bytes());

    hex::encode(hash.as_ref()) == given.to_ascii_lowercase() || STANDARD.encode(hash.as_ref()) == given
}

/// Whether the base64 signature signs the message with the base64 DER (SPKI) public key.
pub fn signs(public_key_base64: &str, message: &str, signature: &str) -> bool {
    let (Ok(der), Ok(signature)) = (
        STANDARD.decode(public_key_base64.trim()),
        STANDARD.decode(signature.trim()),
    ) else {
        return false;
    };
    let Ok(spki) = spki::SubjectPublicKeyInfoRef::try_from(der.as_slice()) else {
        return false;
    };

    UnparsedPublicKey::new(&RSA_PKCS1_2048_8192_SHA256, spki.subject_public_key.raw_bytes())
        .verify(message.as_bytes(), &signature)
        .is_ok()
}

/// Whether the call was signed within 240 seconds of `now`, either way.
pub fn is_fresh(timestamp: &str, now: Timestamp) -> bool {
    timestamp.parse::<Timestamp>().is_ok_and(|signed_at| {
        let seconds = now.as_second() - signed_at.as_second();
        seconds.abs() <= MAX_AGE_SECONDS
    })
}

fn is_valid_version(version: &str) -> bool {
    (1..=128).contains(&version.len())
        && version
            .chars()
            .all(|character| character.is_ascii_alphanumeric() || matches!(character, '.' | '_' | '-'))
}

/// Checks a call against the merchant's key of its version, fetching the key when it is not
/// cached or no longer matches the hash the call names.
pub async fn verify(config: &InPostPay, signed: &Signed<'_>) -> Result<(), Rejection> {
    if !is_fresh(signed.timestamp, laravel::now().timestamp()) {
        return Err(Rejection::Stale);
    }
    if !is_valid_version(signed.version) {
        return Err(Rejection::UnknownKey);
    }

    let cache_key = format!("{}|{}|{}", config.api_url(), config.client_id, signed.version);
    let mut key = match cached(&cache_key) {
        Some(key) if hash_matches(&key.public_key.public_key_base64, signed.key_hash) => key,
        _ => fetch(config, signed.version, &cache_key).await?,
    };
    if key.public_key.version != signed.version {
        return Err(Rejection::UnknownKey);
    }
    if !hash_matches(&key.public_key.public_key_base64, signed.key_hash) {
        return Err(Rejection::KeyHash);
    }
    if key.merchant_external_id.is_empty()
        || (!config.merchant_external_id.is_empty() && key.merchant_external_id != config.merchant_external_id)
    {
        return Err(Rejection::OtherMerchant);
    }

    let message = message(signed.body, &key.merchant_external_id, signed.version, signed.timestamp);
    if signs(&key.public_key.public_key_base64, &message, signed.signature) {
        return Ok(());
    }

    // A key re-issued under the same version: try it once before refusing the call.
    if cached(&cache_key).is_some() {
        key = fetch(config, signed.version, &cache_key).await?;
        if hash_matches(&key.public_key.public_key_base64, signed.key_hash)
            && signs(&key.public_key.public_key_base64, &message, signed.signature)
        {
            return Ok(());
        }
    }

    Err(Rejection::Signature)
}

fn cached(cache_key: &str) -> Option<SigningKey> {
    let keys = KEYS.lock().unwrap_or_else(PoisonError::into_inner);
    let (key, fetched_at) = keys.as_ref()?.get(cache_key)?;

    (laravel::now().timestamp().as_second() - fetched_at.as_second() < 3600).then(|| key.clone())
}

async fn fetch(config: &InPostPay, version: &str, cache_key: &str) -> Result<SigningKey, Rejection> {
    let key = operator::signing_key(config, version).await.map_err(|error| {
        tracing::warn!(version, %error, "InPost Pay signing key could not be fetched");
        Rejection::UnknownKey
    })?;

    KEYS.lock()
        .unwrap_or_else(PoisonError::into_inner)
        .get_or_insert_with(HashMap::new)
        .insert(cache_key.to_owned(), (key.clone(), laravel::now().timestamp()));

    Ok(key)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_message_is_the_base64_of_the_digest_merchant_version_and_time() {
        let expected_digest = STANDARD.encode(digest(&SHA256, b"{}"));
        let decoded = STANDARD
            .decode(message(b"{}", "merchant-1", "v1", "2026-12-10T10:00:00.000Z"))
            .unwrap();

        assert_eq!(
            String::from_utf8(decoded).unwrap(),
            format!("{expected_digest},merchant-1,v1,2026-12-10T10:00:00.000Z")
        );
    }

    fn sign(key: &[u8], message: &str) -> String {
        use ring::signature::{RSA_PKCS1_SHA256, RsaKeyPair};

        let key = RsaKeyPair::from_pkcs8(key).unwrap();
        let mut signature = vec![0; key.public().modulus_len()];
        key.sign(
            &RSA_PKCS1_SHA256,
            &ring::rand::SystemRandom::new(),
            message.as_bytes(),
            &mut signature,
        )
        .unwrap();

        STANDARD.encode(signature)
    }

    #[test]
    fn a_signature_holds_only_for_its_key_and_message() {
        let public = include_str!("../tests/fixtures/merchant-public.b64");
        let other_public = include_str!("../tests/fixtures/other-public.b64");
        let signed = message(br#"{"a":1}"#, "merchant-1", "1", "2026-12-10T10:00:00.000Z");
        let signature = sign(include_bytes!("../tests/fixtures/merchant-key.pk8"), &signed);

        assert!(signs(public, &signed, &signature));
        assert!(!signs(other_public, &signed, &signature));
        let tampered = message(br#"{"a":2}"#, "merchant-1", "1", "2026-12-10T10:00:00.000Z");
        assert!(!signs(public, &tampered, &signature));
        let other_merchant = message(br#"{"a":1}"#, "merchant-2", "1", "2026-12-10T10:00:00.000Z");
        assert!(!signs(public, &other_merchant, &signature));
        assert!(!signs(public, &signed, "not base64"));
        assert!(!signs("not a key", &signed, &signature));
    }

    #[test]
    fn an_empty_body_is_digested_as_no_bytes() {
        let empty = STANDARD.encode(digest(&SHA256, b""));
        let decoded = String::from_utf8(STANDARD.decode(message(b"", "m", "", "")).unwrap()).unwrap();

        assert_eq!(decoded, format!("{empty},m,,"));
    }

    #[test]
    fn the_key_hash_may_be_hex_or_base64() {
        let key = "MIIBIjANBgkq";
        let hash = digest(&SHA256, key.as_bytes());

        assert!(hash_matches(key, &hex::encode(hash.as_ref()).to_uppercase()));
        assert!(hash_matches(key, &STANDARD.encode(hash.as_ref())));
        assert!(!hash_matches(key, "deadbeef"));
    }

    #[test]
    fn calls_older_or_newer_than_240_seconds_are_stale() {
        let now: Timestamp = "2026-12-10T10:00:00Z".parse().unwrap();

        assert!(is_fresh("2026-12-10T09:56:00.000Z", now));
        assert!(is_fresh("2026-12-10T10:04:00Z", now));
        assert!(!is_fresh("2026-12-10T09:55:59Z", now));
        assert!(!is_fresh("2026-12-10T10:04:01Z", now));
        assert!(!is_fresh("", now));
        assert!(!is_fresh("yesterday", now));
    }

    #[test]
    fn versions_are_short_plain_tokens() {
        assert!(is_valid_version("v1.2_3-4"));
        assert!(!is_valid_version(""));
        assert!(!is_valid_version("../keys"));
        assert!(!is_valid_version(&"a".repeat(129)));
    }

    #[test]
    fn a_garbled_key_or_signature_does_not_verify() {
        assert!(!signs("not base64", "message", "c2ln"));
        assert!(!signs("c2ln", "message", "c2ln"));
    }
}
