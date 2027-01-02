//! Client for the state service of the Private layer

use anyhow::{Context, Result};
use std::time::Duration;
use tonic::transport::{Channel, Endpoint};

use proto::state_service_client::StateServiceClient;

/// Generated from `proto/silvana/state/v1/state.proto`
#[allow(dead_code)]
pub mod proto {
    tonic::include_proto!("silvana.state.v1");
}

/// Connect to the state service, with time limits for the connection and for each call
pub async fn connect(url: &str) -> Result<StateServiceClient<Channel>> {
    let channel = Endpoint::new(url.to_string())
        .context("Invalid STATE_SERVICE_URL")?
        .connect_timeout(Duration::from_secs(10))
        .timeout(Duration::from_secs(60))
        .connect()
        .await
        .context("Failed to connect to State Service")?;
    Ok(StateServiceClient::new(channel))
}
