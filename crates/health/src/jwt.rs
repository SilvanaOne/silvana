//! JWT creation and verification for health metrics endpoint authentication

use anyhow::{Result, anyhow};
use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use ed25519_dalek::{Signature, Signer, SigningKey, Verifier, VerifyingKey};
use jsonwebtoken::{Algorithm, dangerous::insecure_decode_claims, decode_header};
use serde::{Deserialize, Serialize, de::IgnoredAny};
use std::time::{SystemTime, UNIX_EPOCH};

/// JWT claims structure for health metrics
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HealthClaims {
    pub url: String, // Endpoint URL to send metrics to
    pub id: String,  // Unique tracking ID
    pub sub: String, // Ed25519 public key (hex) for verification
    pub exp: u64,    // Expiration timestamp
    pub iat: u64,    // Issued at timestamp
}

/// Health tokens name no audience, so a token with one was made for another service.
#[derive(Deserialize)]
struct ReceivedClaims {
    #[serde(flatten)]
    claims: HealthClaims,
    aud: Option<IgnoredAny>,
}

/// Ed25519 keypair for JWT signing and verification
#[derive(Debug, Clone)]
pub struct Ed25519Keypair {
    /// Private key (secret) as hex string
    pub private_key_hex: String,
    /// Public key as hex string
    pub public_key_hex: String,
}

/// Generate a new Ed25519 keypair for JWT signing
///
/// This generates a cryptographically secure Ed25519 keypair using the system's
/// random number generator. The keypair can be used for creating and verifying
/// health metric JWT tokens.
///
/// # Returns
/// An Ed25519Keypair containing both private and public keys as hex strings
///
/// # Example
/// ```
/// use health::generate_ed25519_keypair;
///
/// # fn main() -> anyhow::Result<()> {
/// let keypair = generate_ed25519_keypair()?;
/// println!("Private key: {}", keypair.private_key_hex);
/// println!("Public key: {}", keypair.public_key_hex);
///
/// // Save these to environment variables or secure storage
/// // HEALTH_PRIVATE_KEY=<private_key_hex>
/// // HEALTH_PUBLIC_KEY=<public_key_hex>
/// # Ok(())
/// # }
/// ```
pub fn generate_ed25519_keypair() -> Result<Ed25519Keypair> {
    use rand::{TryRng, rngs::SysRng};

    // Generate 32 random bytes for the secret key
    let mut secret_bytes = [0u8; 32];
    SysRng
        .try_fill_bytes(&mut secret_bytes)
        .map_err(|e| anyhow!("Failed to generate a private key: {}", e))?;

    // Create signing key from the random bytes
    let signing_key = SigningKey::from_bytes(&secret_bytes);
    let verifying_key = signing_key.verifying_key();

    // Encode keys as hexadecimal
    let private_key_hex = hex::encode(signing_key.to_bytes());
    let public_key_hex = hex::encode(verifying_key.to_bytes());

    Ok(Ed25519Keypair {
        private_key_hex,
        public_key_hex,
    })
}

/// Create a JWT token for health metrics endpoint authentication
///
/// This creates a JWT token that encodes the endpoint URL and tracking ID,
/// signed with Ed25519 private key.
///
/// # Arguments
/// * `secret_key_bytes` - The 32-byte Ed25519 secret key
/// * `public_key_hex` - The hex-encoded Ed25519 public key
/// * `url` - The endpoint URL to send metrics to
/// * `id` - Unique tracking ID
/// * `exp` - Expiration timestamp (Unix timestamp in seconds)
///
/// # Returns
/// A JWT token string that can be used for authentication
///
/// # Example
/// ```no_run
/// use health::create_health_jwt;
/// use ed25519_dalek::SigningKey;
/// use hex;
///
/// # fn example() -> Result<(), Box<dyn std::error::Error>> {
/// let secret_key = [0u8; 32];
/// let signing_key = SigningKey::from_bytes(&secret_key);
/// let public_key_hex = hex::encode(signing_key.verifying_key().to_bytes());
/// let exp = std::time::SystemTime::now()
///     .duration_since(std::time::UNIX_EPOCH)?
///     .as_secs() + 3600;
///
/// let jwt = create_health_jwt(
///     &secret_key,
///     &public_key_hex,
///     "https://example.com/health",
///     "unique-id",
///     exp,
/// )?;
/// # Ok(())
/// # }
/// ```
pub fn create_health_jwt(
    secret_key_bytes: &[u8; 32],
    public_key_hex: &str,
    url: &str,
    id: &str,
    exp: u64,
) -> Result<String> {
    let signing_key = SigningKey::from_bytes(secret_key_bytes);

    let now = SystemTime::now().duration_since(UNIX_EPOCH)?.as_secs();

    let claims = HealthClaims {
        url: url.to_string(),
        id: id.to_string(),
        sub: public_key_hex.to_string(),
        exp,
        iat: now,
    };

    // Create JWT header (EdDSA algorithm)
    let header = jsonwebtoken::Header::new(jsonwebtoken::Algorithm::EdDSA);

    // Encode header and payload
    let header_b64 = base64_url_encode(&serde_json::to_vec(&header)?);
    let payload_b64 = base64_url_encode(&serde_json::to_vec(&claims)?);

    // Sign the token
    let message = format!("{}.{}", header_b64, payload_b64);
    let signature = signing_key.sign(message.as_bytes());
    let signature_b64 = base64_url_encode(&signature.to_bytes());

    Ok(format!("{}.{}", message, signature_b64))
}

/// Verify a health JWT token signed with Ed25519
///
/// Verifies the signature and expiration of the JWT token.
///
/// # Arguments
/// * `token` - The JWT token string
/// * `public_key_bytes` - The 32-byte Ed25519 public key for verification
///
/// # Returns
/// Decoded claims if verification succeeds
pub fn verify_health_jwt(token: &str, public_key_bytes: &[u8; 32]) -> Result<HealthClaims> {
    // Decode the header to ensure it's using EdDSA
    let header = decode_header(token)?;

    if header.alg != Algorithm::EdDSA {
        return Err(anyhow!(
            "Invalid algorithm: expected EdDSA, got {:?}",
            header.alg
        ));
    }

    // Split the token to get signature
    let parts: Vec<&str> = token.split('.').collect();
    if parts.len() != 3 {
        return Err(anyhow!("Invalid JWT format"));
    }

    // Nothing in the claims counts until the checks below have passed.
    let ReceivedClaims { claims, aud } = insecure_decode_claims(token)
        .map_err(|e| anyhow!("Failed to decode JWT claims: {}", e))?;
    if aud.is_some() {
        return Err(anyhow!("Invalid audience: the token is for another service"));
    }

    // Parse the public key
    if public_key_bytes.len() != 32 {
        return Err(anyhow!(
            "Invalid public key length: expected 32 bytes, got {} bytes",
            public_key_bytes.len()
        ));
    }
    // Safe: we've verified the length is exactly 32 bytes above
    let mut public_key_array = [0u8; 32];
    public_key_array.copy_from_slice(public_key_bytes);
    let public_key = VerifyingKey::from_bytes(&public_key_array)
        .map_err(|e| anyhow!("Failed to create verifying key: {}", e))?;

    // Create the message to verify (header.payload)
    // Safe: we've verified parts.len() == 3 above, so indices 0 and 1 exist
    let message = format!("{}.{}", parts[0], parts[1]);

    // Decode the signature from base64url
    // Safe: we've verified parts.len() == 3 above, so index 2 exists
    let signature_bytes = base64_url_decode(parts[2])
        .map_err(|e| anyhow!("Failed to decode signature from base64url: {}", e))?;
    if signature_bytes.len() != 64 {
        return Err(anyhow!(
            "Invalid signature length: expected 64 bytes, got {} bytes",
            signature_bytes.len()
        ));
    }

    let signature_array: [u8; 64] = signature_bytes
        .try_into()
        .map_err(|_| anyhow!("Failed to convert signature bytes to array"))?;
    let signature = Signature::from_bytes(&signature_array);

    // Verify the signature
    public_key
        .verify(message.as_bytes(), &signature)
        .map_err(|_| anyhow!("Invalid signature: JWT signature verification failed"))?;

    // Check expiration
    let now = SystemTime::now().duration_since(UNIX_EPOCH)?.as_secs();

    if claims.exp <= now {
        let expired_ago = now.saturating_sub(claims.exp);
        return Err(anyhow!(
            "Token expired: exp={}, now={}, expired {} seconds ago",
            claims.exp,
            now,
            expired_ago
        ));
    }

    Ok(claims)
}

/// Decode a health JWT token without verification
///
/// This is used to extract the URL and ID from the JWT_HEALTH environment variable.
/// The public key is extracted from the `sub` claim for later verification.
///
/// # Arguments
/// * `token` - The JWT token string
///
/// # Returns
/// Decoded claims (without signature verification)
pub fn decode_health_jwt(token: &str) -> Result<HealthClaims> {
    // Decode the header
    let header = decode_header(token)?;

    if header.alg != Algorithm::EdDSA {
        return Err(anyhow!(
            "Invalid algorithm: expected EdDSA, got {:?}",
            header.alg
        ));
    }

    insecure_decode_claims(token).map_err(|e| anyhow!("Failed to decode JWT claims: {}", e))
}

/// Base64URL encode (without padding)
fn base64_url_encode(data: &[u8]) -> String {
    URL_SAFE_NO_PAD.encode(data)
}

/// Base64URL decode (without padding)
fn base64_url_decode(data: &str) -> Result<Vec<u8>> {
    Ok(URL_SAFE_NO_PAD.decode(data)?)
}
