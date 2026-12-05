//! Owner-generated, short-lived pairing offers and independent device tokens.
//! These are credential primitives, not a TLS handshake or credential store.
//! Only redeem offers over TLS after the client has verified the pinned host
//! certificate; persist a successful device credential privately before
//! acknowledging enrollment. Never log or put the bundle in a URL.
use std::{io, net::SocketAddr, time::{Duration, Instant}};

use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use serde::{Deserialize, Serialize};

const VERSION: u16 = 1;
const LIFETIME: Duration = Duration::from_secs(300);
const MAX_BUNDLE: usize = 2048;

fn invalid() -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, "Invalid or expired Lyra pairing credential")
}

/// Intentionally not Debug, Display, Clone or Serialize. Call expose only
/// at the explicit owner UI, private persistence or authenticated wire boundary.
pub struct Token([u8; 32]);

impl Token {
    pub fn generate() -> io::Result<Self> {
        let mut bytes = [0; 32];
        getrandom::fill(&mut bytes).map_err(|error| io::Error::other(error.to_string()))?;
        Ok(Self(bytes))
    }

    pub fn parse(text: &str) -> io::Result<Self> {
        if text.len() != 43 { return Err(invalid()); }
        let bytes = URL_SAFE_NO_PAD.decode(text).map_err(|_| invalid())?;
        let bytes: [u8; 32] = bytes.try_into().map_err(|_| invalid())?;
        let token = Self(bytes);
        if token.expose() != text { return Err(invalid()); }
        Ok(token)
    }

    pub fn expose(&self) -> String { URL_SAFE_NO_PAD.encode(self.0) }

    /// Public, stable identifier for this enrollment, not the credential.
    /// A newly paired device must never inherit the old device's catalog.
    pub fn device_id(&self) -> String {
        use std::fmt::Write as _;
        let mut hash = ring::digest::Context::new(&ring::digest::SHA256);
        hash.update(b"lyra-device-id-v1");
        hash.update(&self.0);
        let mut id = String::with_capacity(64);
        for byte in hash.finish().as_ref() { let _ = write!(id, "{byte:02x}"); }
        id
    }

    pub fn matches(&self, candidate: &str) -> bool {
        let Ok(candidate) = Self::parse(candidate) else { return false; };
        self.0.iter().zip(candidate.0).fold(0u8, |diff, (a, b)| diff | (*a ^ b)) == 0
    }
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct BundleWire {
    version: u16,
    endpoint: SocketAddr,
    certificate_sha256: String,
    enrollment_token: String,
}

/// A single paste transfers endpoint, public certificate fingerprint and
/// a 256-bit enrollment secret out of band. The fingerprint must be checked
/// by the TLS adapter, not just displayed to the user.
pub struct Bundle {
    pub endpoint: SocketAddr,
    pub certificate_sha256: String,
    pub enrollment_token: Token,
}

/// Restrict Compute listener addresses and legacy bundle offers to private IPv4 and loopback.
pub fn allowed_endpoint(endpoint: SocketAddr) -> bool {
    matches!(endpoint, SocketAddr::V4(address) if address.port() != 0
        && (address.ip().is_private() || address.ip().is_loopback()))
}

fn validate_endpoint(endpoint: SocketAddr, pin: &str) -> io::Result<()> {
    if !allowed_endpoint(endpoint)
        || pin.len() != 64 || !pin.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b)) {
        return Err(invalid());
    }
    Ok(())
}

impl Bundle {
    pub fn parse(text: &str) -> io::Result<Self> {
        if text.len() > MAX_BUNDLE { return Err(invalid()); }
        let wire: BundleWire = serde_json::from_str(text).map_err(|_| invalid())?;
        if wire.version != VERSION { return Err(invalid()); }
        validate_endpoint(wire.endpoint, &wire.certificate_sha256)?;
        Ok(Self {
            endpoint: wire.endpoint,
            certificate_sha256: wire.certificate_sha256,
            enrollment_token: Token::parse(&wire.enrollment_token)?,
        })
    }

    fn expose(&self) -> io::Result<String> {
        Ok(serde_json::to_string(&BundleWire {
            version: VERSION,
            endpoint: self.endpoint,
            certificate_sha256: self.certificate_sha256.clone(),
            enrollment_token: self.enrollment_token.expose(),
        })?)
    }
}

/// Keep exactly one current offer on the compute host, behind the local
/// owner's setup lock. Regenerating/revoking drops the old offer. No offer
/// survives a host restart; expiration uses monotonic time.
pub struct Offer {
    bundle: Option<Bundle>,
    expires: Instant,
}

impl Offer {
    pub fn new(endpoint: SocketAddr, certificate_sha256: String) -> io::Result<Self> {
        validate_endpoint(endpoint, &certificate_sha256)?;
        Ok(Self {
            bundle: Some(Bundle { endpoint, certificate_sha256, enrollment_token: Token::generate()? }),
            expires: Instant::now() + LIFETIME,
        })
    }

    pub fn copy_bundle(&self) -> io::Result<String> {
        if Instant::now() >= self.expires { return Err(invalid()); }
        self.bundle.as_ref().ok_or_else(invalid)?.expose()
    }

    /// The caller serializes redemption and enrollment persistence. An
    /// accepted offer is consumed before returning a fresh independent token.
    /// If persistence or reply delivery fails, create a new local offer;
    /// never replay the consumed enrollment secret.
    pub fn redeem(&mut self, candidate: &str) -> io::Result<Token> {
        if Instant::now() >= self.expires {
            self.bundle = None;
            return Err(invalid());
        }
        if !self.bundle.as_ref().is_some_and(|bundle| bundle.enrollment_token.matches(candidate)) {
            return Err(invalid());
        }
        let credential = Token::generate()?;
        self.bundle = None;
        Ok(credential)
    }

    pub fn revoke(&mut self) { self.bundle = None; }
}

const CODE_ALPHABET: &[u8; 32] = b"ABCDEFGHJKLMNPQRSTUVWXYZ23456789";
const CODE_ATTEMPTS: u8 = 5;

pub fn normalize_code(input: &str) -> io::Result<String> {
    let code = input.trim().to_ascii_uppercase();
    let raw = match code.as_bytes() {
        [a,b,c,b'-',d,e,f] => [*a,*b,*c,*d,*e,*f],
        [a,b,c,d,e,f] => [*a,*b,*c,*d,*e,*f],
        _ => return Err(invalid()),
    };
    if !raw.iter().all(|byte| CODE_ALPHABET.contains(byte)) { return Err(invalid()); }
    Ok(format!("{}-{}", std::str::from_utf8(&raw[..3]).map_err(|_| invalid())?,
        std::str::from_utf8(&raw[3..]).map_err(|_| invalid())?))
}

/// A one-time password, used only inside SPAKE2, never as a wire token.
pub struct ShortOffer {
    code: zeroize::Zeroizing<String>,
    generation: Token,
    expires: Instant,
    attempts: u8,
}

impl ShortOffer {
    pub fn new() -> io::Result<Self> {
        let mut bytes = [0u8; 6];
        getrandom::fill(&mut bytes).map_err(|error| io::Error::other(error.to_string()))?;
        for byte in &mut bytes { *byte = CODE_ALPHABET[usize::from(*byte & 31)]; }
        let code = normalize_code(std::str::from_utf8(&bytes).map_err(|_| invalid())?)?;
        Ok(Self { code: zeroize::Zeroizing::new(code), generation: Token::generate()?, expires: Instant::now() + LIFETIME, attempts: CODE_ATTEMPTS })
    }

    pub fn view(&self) -> Option<(String, u64, u8)> {
        let remaining = self.expires.checked_duration_since(Instant::now())?;
        if self.attempts == 0 { return None; }
        Some((self.code.as_str().to_owned(), remaining.as_secs().saturating_add(1), self.attempts))
    }

    pub fn begin(&mut self) -> io::Result<(String, String)> {
        if self.view().is_none() { return Err(invalid()); }
        self.attempts -= 1;
        Ok((self.code.as_str().to_owned(), self.generation.expose()))
    }

    pub fn consume(&self, generation: &str) -> io::Result<()> {
        if Instant::now() >= self.expires || !self.generation.matches(generation) { return Err(invalid()); }
        Ok(())
    }
}

#[cfg(test)]
mod short_code_tests {
    use super::*;
    #[test]
    fn code_format_and_attempt_limit() {
        let mut offer = ShortOffer::new().unwrap();
        let (code, _, remaining) = offer.view().unwrap();
        assert_eq!(code.len(), 7);
        assert_eq!(remaining, 5);
        assert_eq!(normalize_code(&code.to_lowercase()).unwrap(), code);
        assert!(normalize_code("000-111").is_err());
        let mut generation = String::new();
        for _ in 0..5 { generation = offer.begin().unwrap().1; }
        assert!(offer.begin().is_err());
        assert!(offer.consume(&generation).is_ok());
        assert!(ShortOffer::new().unwrap().consume(&generation).is_err());
    }
}
