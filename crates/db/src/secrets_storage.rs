use anyhow::{anyhow, Result};
use aws_sdk_dynamodb::{Client, primitives::Blob, types::AttributeValue};
use kms::{EncryptedData, KMS};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::sync::Arc;
use tracing::{debug, info};

/// Key for identifying a unique secret
#[derive(Debug, Serialize, Deserialize, Eq, PartialEq)]
pub struct SecretKey {
    pub developer: String,
    pub agent: String,
    pub app: Option<String>,
    pub app_instance: Option<String>,
    pub name: Option<String>,
}

/// Value stored in the database
#[derive(Debug, Serialize, Deserialize)]
pub struct SecretValue {
    pub encrypted_secret: Vec<u8>,  // The secret encrypted with KMS
    pub created_at: i64,
    pub updated_at: i64,
}

pub struct SecureSecretsStorage {
    client: Arc<Client>,
    table_name: String,
    kms: Arc<KMS>,
}

impl SecureSecretsStorage {
    pub async fn new(table_name: String, kms_key_id: String) -> Result<Self> {
        // Reuse the global DynamoDB client if available
        let client = if let Some(client) = super::DYNAMODB_CLIENT.get() {
            debug!("Reusing existing DynamoDB client for secrets storage");
            client.clone()
        } else {
            info!("Initializing new DynamoDB client for secrets storage");
            let config = kms::aws_settings().await;
            let new_client = Arc::new(Client::new(&config));
            
            // Try to set the client
            match super::DYNAMODB_CLIENT.set(new_client.clone()) {
                Ok(_) => {
                    info!("DynamoDB client initialized for secrets storage");
                    new_client
                }
                Err(_) => {
                    // Another thread initialized it first
                    super::DYNAMODB_CLIENT.get()
                        .ok_or_else(|| anyhow!("DynamoDB client not initialized despite concurrent set"))?
                        .clone()
                }
            }
        };
        
        let kms = Arc::new(KMS::new(kms_key_id).await?);
        
        Ok(Self {
            client,
            table_name,
            kms,
        })
    }
    
    /// Store a new secret
    pub async fn store_secret(
        &self,
        developer: &str,
        agent: &str,
        app: Option<&str>,
        app_instance: Option<&str>,
        name: Option<&str>,
        secret_value: &str,
    ) -> Result<()> {
        let key = SecretKey {
            developer: developer.to_string(),
            agent: agent.to_string(),
            app: app.map(|s| s.to_string()),
            app_instance: app_instance.map(|s| s.to_string()),
            name: name.map(|s| s.to_string()),
        };
        
        let primary_key = self.create_primary_key(&key)?;
        
        // Encrypt the secret
        let encrypted_secret = self.kms.encrypt(secret_value.as_bytes()).await?;
        
        // Store in database
        let now = time::OffsetDateTime::now_utc().unix_timestamp();
        let value = SecretValue {
            encrypted_secret: bcs::to_bytes(&encrypted_secret)?,
            created_at: now,
            updated_at: now,
        };
        
        self.store_secret_value(&primary_key, &value).await?;
        info!("Stored secret for {}:{} (app: {:?}, instance: {:?}, name: {:?})", 
              developer, agent, app, app_instance, name);
        
        Ok(())
    }
    
    /// Retrieve a secret
    pub async fn retrieve_secret(
        &self,
        developer: &str,
        agent: &str,
        app: Option<&str>,
        app_instance: Option<&str>,
        name: Option<&str>,
    ) -> Result<Option<String>> {
        let key = SecretKey {
            developer: developer.to_string(),
            agent: agent.to_string(),
            app: app.map(|s| s.to_string()),
            app_instance: app_instance.map(|s| s.to_string()),
            name: name.map(|s| s.to_string()),
        };
        
        let primary_key = self.create_primary_key(&key)?;
        
        if let Some(value) = self.get_secret_value(&primary_key).await? {
            // Decrypt the secret
            let encrypted_data: EncryptedData = bcs::from_bytes(&value.encrypted_secret)?;
            let decrypted = self.kms.decrypt(&encrypted_data).await?;
            let secret_string = String::from_utf8(decrypted)?;
            
            info!("Retrieved secret for {}:{} (app: {:?}, instance: {:?}, name: {:?})", 
                  developer, agent, app, app_instance, name);
            Ok(Some(secret_string))
        } else {
            info!("Secret not found for {}:{} (app: {:?}, instance: {:?}, name: {:?})", 
                  developer, agent, app, app_instance, name);
            Ok(None)
        }
    }
    
    fn create_primary_key(&self, key: &SecretKey) -> Result<Vec<u8>> {
        bcs::to_bytes(key).map_err(|e| anyhow!("Failed to serialize key: {}", e))
    }
    
    async fn get_secret_value(&self, primary_key: &[u8]) -> Result<Option<SecretValue>> {
        let key = HashMap::from([
            ("id".to_string(), AttributeValue::B(Blob::new(primary_key.to_vec()))),
        ]);
        
        let result = self.client
            .get_item()
            .table_name(&self.table_name)
            .set_key(Some(key))
            .send()
            .await?;
        
        if let Some(item) = result.item {
            let value_attr = item.get("value")
                .ok_or_else(|| anyhow!("Missing 'value' attribute"))?;
            
            let value_blob = value_attr.as_b()
                .map_err(|_| anyhow!("Expected binary attribute for value"))?;
            
            let value: SecretValue = bcs::from_bytes(value_blob.as_ref())?;
            Ok(Some(value))
        } else {
            Ok(None)
        }
    }
    
    async fn store_secret_value(&self, primary_key: &[u8], value: &SecretValue) -> Result<()> {
        let value_bytes = bcs::to_bytes(value)?;
        
        let mut item = HashMap::new();
        item.insert("id".to_string(), AttributeValue::B(Blob::new(primary_key.to_vec())));
        item.insert("value".to_string(), AttributeValue::B(Blob::new(value_bytes)));
        item.insert("created_at".to_string(), AttributeValue::N(value.created_at.to_string()));
        item.insert("updated_at".to_string(), AttributeValue::N(value.updated_at.to_string()));
        
        self.client
            .put_item()
            .table_name(&self.table_name)
            .set_item(Some(item))
            .send()
            .await?;
        
        info!("Secret stored successfully");
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::{EncryptedData, SecretKey, SecretValue};

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    fn key(parts: [&str; 2], options: [Option<&str>; 3]) -> SecretKey {
        let [app, app_instance, name] = options.map(|part| part.map(str::to_string));
        SecretKey { developer: parts[0].to_string(), agent: parts[1].to_string(), app, app_instance, name }
    }

    fn content() -> EncryptedData {
        EncryptedData { encrypted_data_key: vec![1, 2], encrypted_content: vec![3; 200], nonce: vec![4; 12] }
    }

    /// The names are the key in the database: other bytes for the same names would hide stored secrets.
    #[test]
    fn stored_bytes_are_fixed() -> TestResult {
        let names = bcs::to_bytes(&key(["dev", "agent"], [Some("app"), None, Some("")]))?;
        assert_eq!(names, b"\x03dev\x05agent\x01\x03app\x00\x01\x00");

        let data = bcs::to_bytes(&content())?;
        assert_eq!(data, [&[2, 1, 2, 200, 1][..], &[3; 200], &[12], &[4; 12]].concat());
        let value = SecretValue { encrypted_secret: vec![9], created_at: 1, updated_at: -1 };
        assert_eq!(bcs::to_bytes(&value)?, [&[1, 9][..], &1i64.to_le_bytes(), &[0xff; 8]].concat());
        Ok(())
    }

    #[test]
    fn different_names_have_different_keys() -> TestResult {
        let keys = [
            key(["ab", "c"], [None, None, None]),
            key(["a", "bc"], [None, None, None]),
            key(["ab", "c"], [Some(""), None, None]),
            key(["ab", "c"], [Some("x"), None, None]),
            key(["ab", "c"], [None, Some("x"), None]),
            key(["ab", "c"], [None, None, Some("x")]),
        ];
        let bytes = keys.iter().map(bcs::to_bytes).collect::<Result<std::collections::HashSet<_>, _>>()?;
        assert_eq!(bytes.len(), keys.len());
        Ok(())
    }

    #[test]
    fn stored_contents_are_read_back_and_damaged_ones_are_refused() -> TestResult {
        let value = SecretValue { encrypted_secret: bcs::to_bytes(&content())?, created_at: i64::MAX, updated_at: 0 };
        let stored = bcs::to_bytes(&value)?;
        let read: SecretValue = bcs::from_bytes(&stored)?;
        assert_eq!((read.created_at, read.updated_at), (i64::MAX, 0));
        let data: EncryptedData = bcs::from_bytes(&read.encrypted_secret)?;
        assert_eq!(data.encrypted_data_key, content().encrypted_data_key);
        assert_eq!(data.encrypted_content, content().encrypted_content);
        assert_eq!(data.nonce, content().nonce);

        for length in 0..stored.len() {
            assert!(bcs::from_bytes::<SecretValue>(&stored[..length]).is_err(), "{length} bytes");
        }
        assert!(bcs::from_bytes::<SecretValue>(&[&stored[..], &[0]].concat()).is_err());
        assert!(bcs::from_bytes::<EncryptedData>(&[0xff; 64]).is_err());
        Ok(())
    }
}
