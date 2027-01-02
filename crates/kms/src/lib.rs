use aes_gcm::{
    Aes256Gcm, Nonce,
    aead::{Aead, KeyInit},
};
use anyhow::{Result, anyhow};
use aws_config::{BehaviorVersion, ConfigLoader, SdkConfig, timeout::TimeoutConfig};
use aws_sdk_kms::{Client, primitives::Blob};
use rand::{TryRng, rngs::SysRng};
use serde::{Deserialize, Serialize};
use std::sync::{Arc, OnceLock};
use std::time::Duration;
use tracing::{info, error};

// Global static to store the KMS client
static KMS_CLIENT: OnceLock<Arc<Client>> = OnceLock::new();

/// The AWS settings of this machine, for calls with small contents such as those of KMS and DynamoDB.
pub async fn aws_settings() -> SdkConfig {
    with_time_limits(aws_config::defaults(BehaviorVersion::latest())).load().await
}

/// Without these limits, a call waits forever for a server that accepts the connection and never answers.
fn with_time_limits(loader: ConfigLoader) -> ConfigLoader {
    loader.timeout_config(
        TimeoutConfig::builder()
            .connect_timeout(Duration::from_secs(3))
            .operation_attempt_timeout(Duration::from_secs(10))
            .operation_timeout(Duration::from_secs(25))
            .build(),
    )
}

/// Encrypted data container that includes both the encrypted data key and the encrypted content
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EncryptedData {
    /// The encrypted data key from KMS (ciphertext blob for storage/later decryption)
    pub encrypted_data_key: Vec<u8>,
    /// The actual data encrypted with the plaintext data key
    pub encrypted_content: Vec<u8>,
    /// The nonce used for AES-GCM encryption
    pub nonce: Vec<u8>,
}

#[derive(Clone)]
pub struct KMS {
    client: Arc<Client>,
    key_id: String,
}

impl KMS {
    pub async fn new(key_id: impl Into<String>) -> Result<Self> {
        // Get or initialize the KMS client (reused across invocations)
        let client = if let Some(client) = KMS_CLIENT.get() {
            info!("Reusing existing KMS client from previous invocation");
            client.clone()
        } else {
            info!("Initializing new KMS client for first invocation");
            let config = aws_settings().await;
            let new_client = Arc::new(Client::new(&config));
            
            // Try to set the client, but if another thread beat us to it, use theirs
            match KMS_CLIENT.set(new_client.clone()) {
                Ok(_) => {
                    info!("KMS client initialized and cached");
                    new_client
                }
                Err(_) => {
                    // Another thread initialized it first, use that one
                    info!("Another thread initialized KMS client, using that");
                    KMS_CLIENT.get()
                        .ok_or_else(|| anyhow!("KMS client not initialized despite concurrent set"))?
                        .clone()
                }
            }
        };

        Ok(Self {
            client,
            key_id: key_id.into(),
        })
    }

    pub async fn encrypt(&self, data: &[u8]) -> Result<EncryptedData> {
        info!("KMS: Generating data key...");
        let data_key_response = self
            .client
            .generate_data_key()
            .key_id(&self.key_id)
            .key_spec(aws_sdk_kms::types::DataKeySpec::Aes256)
            .send()
            .await
            .map_err(|e| {
                error!("Failed to generate KMS data key: {}", e);
                anyhow!("Failed to generate KMS data key: {}", e)
            })?;

        let plaintext_key = data_key_response
            .plaintext()
            .ok_or_else(|| anyhow!("No plaintext key returned from KMS"))?;

        let encrypted_data_key = data_key_response
            .ciphertext_blob()
            .ok_or_else(|| anyhow!("No encrypted data key returned from KMS"))?;

        let (nonce, encrypted_content) = seal(plaintext_key.as_ref(), data)?;

        Ok(EncryptedData {
            encrypted_data_key: encrypted_data_key.as_ref().to_vec(),
            encrypted_content,
            nonce: nonce.to_vec(),
        })
    }

    /// Decrypt data using KMS
    pub async fn decrypt(&self, encrypted_data: &EncryptedData) -> Result<Vec<u8>> {
        info!("KMS: Decrypting data key...");
        
        // Decrypt the data key using KMS
        let decrypt_response = self
            .client
            .decrypt()
            .ciphertext_blob(Blob::new(encrypted_data.encrypted_data_key.clone()))
            .key_id(&self.key_id)
            .send()
            .await
            .map_err(|e| {
                error!("Failed to decrypt KMS data key: {}", e);
                anyhow!("Failed to decrypt KMS data key: {}", e)
            })?;

        let plaintext_key = decrypt_response
            .plaintext()
            .ok_or_else(|| anyhow!("No plaintext key returned from KMS decrypt"))?;

        let decrypted_data = open(
            plaintext_key.as_ref(),
            &encrypted_data.nonce,
            &encrypted_data.encrypted_content,
        )?;

        info!("KMS: Data decrypted");
        Ok(decrypted_data)
    }
}

/// Encrypts with AES-256-GCM and a new random nonce. Returns the nonce, and the content with its tag.
fn seal(key: &[u8], data: &[u8]) -> Result<([u8; 12], Vec<u8>)> {
    let cipher =
        Aes256Gcm::new_from_slice(key).map_err(|e| anyhow!("Failed to create AES cipher: {e}"))?;
    let mut nonce = [0u8; 12];
    SysRng
        .try_fill_bytes(&mut nonce)
        .map_err(|e| anyhow!("Failed to create a nonce: {e}"))?;
    let content = cipher
        .encrypt(&Nonce::from(nonce), data)
        .map_err(|e| anyhow!("Failed to encrypt data: {e}"))?;
    Ok((nonce, content))
}

fn open(key: &[u8], nonce: &[u8], content: &[u8]) -> Result<Vec<u8>> {
    let cipher =
        Aes256Gcm::new_from_slice(key).map_err(|e| anyhow!("Failed to create AES cipher: {e}"))?;
    let nonce: [u8; 12] = nonce.try_into().map_err(|_| {
        anyhow!(
            "Invalid nonce length: expected 12 bytes, got {}",
            nonce.len()
        )
    })?;
    cipher
        .decrypt(&Nonce::from(nonce), content)
        .map_err(|e| anyhow!("Failed to decrypt data: {e}"))
}

#[cfg(test)]
mod tests {
    use super::{open, seal, with_time_limits};
    use aws_config::{BehaviorVersion, Region};
    use aws_sdk_kms::config::Credentials;
    use std::time::Duration;
    use tokio::time::{Instant, pause, timeout};

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    /// The clock jumps ahead as soon as the server has accepted, so the test does not wait.
    #[tokio::test]
    async fn a_call_to_a_silent_server_ends() -> TestResult {
        let server = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
        let address = format!("http://{}", server.local_addr()?);
        tokio::spawn(async move {
            let mut connections = Vec::new();
            while let Ok(connection) = server.accept().await {
                if connections.is_empty() {
                    pause();
                }
                connections.push(connection);
            }
        });
        let loader = aws_config::defaults(BehaviorVersion::latest())
            .region(Region::from_static("us-east-1"))
            .credentials_provider(Credentials::new("test", "test", None, None, "test"))
            .endpoint_url(address);
        let config = with_time_limits(loader).load().await;

        let start = Instant::now();
        let call = aws_sdk_kms::Client::new(&config).list_keys().send();
        let result = timeout(Duration::from_secs(600), call).await.map_err(|_| "the call has no time limit")?;
        assert!(result.is_err());
        assert!(start.elapsed() < Duration::from_secs(30), "{:?}", start.elapsed());
        Ok(())
    }

    /// Test cases 13 and 14 of the GCM specification: what an earlier version stored must stay readable.
    #[test]
    fn known_contents_are_readable() -> TestResult {
        let tag_only = hex::decode("530f8afbc74536b9a963b4f1c4cb738b")?;
        assert_eq!(open(&[0; 32], &[0; 12], &tag_only)?, b"");
        let content = hex::decode(concat!(
            "cea7403d4d606b6e074ec5d3baf39d18",
            "d0d1c8a799996bf0265b98b5d48ab919"
        ))?;
        assert_eq!(open(&[0; 32], &[0; 12], &content)?, [0; 16]);
        Ok(())
    }

    #[test]
    fn changed_contents_are_refused() -> TestResult {
        let (key, text) = ([7; 32], b"a secret of an agent");
        let (nonce, content) = seal(&key, text)?;
        assert_eq!(open(&key, &nonce, &content)?, text);
        assert_eq!(content.len(), text.len() + 16);

        for place in [0, text.len(), content.len() - 1] {
            let mut changed = content.clone();
            changed[place] ^= 1;
            assert!(open(&key, &nonce, &changed).is_err(), "byte {place}");
        }
        assert!(open(&key, &nonce, &content[1..]).is_err());
        assert!(open(&key, &nonce, &[]).is_err());
        assert!(open(&[8; 32], &nonce, &content).is_err());
        assert!(open(&key, &[0; 12], &content).is_err());
        for wrong in [&nonce[..11], &[0; 16], &[]] {
            assert!(open(&key, wrong, &content).is_err());
        }
        assert!(open(&key[..16], &nonce, &content).is_err());
        assert!(seal(&key[..31], text).is_err());
        Ok(())
    }

    #[test]
    fn each_encryption_has_its_own_nonce() -> TestResult {
        let mut nonces = std::collections::HashSet::new();
        for _ in 0..1000 {
            assert!(nonces.insert(seal(&[7; 32], b"text")?.0));
        }
        Ok(())
    }
}
