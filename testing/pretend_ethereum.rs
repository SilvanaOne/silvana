//! A small Ethereum node for tests: it accepts every transaction and keeps what it was asked to do.

use std::fmt::Write as _;
use std::sync::{Arc, Mutex, PoisonError};

use alloy::consensus::{Transaction as _, TxEnvelope};
use alloy::eips::eip2718::Decodable2718 as _;
use alloy::primitives::{Address, Bytes, keccak256};
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt as _, AsyncReadExt as _, AsyncWriteExt as _, BufReader};
use tokio::net::{TcpListener, TcpStream};

type Error = Box<dyn std::error::Error + Send + Sync>;

pub const CHAIN_ID: u64 = 31337;

/// A contract call, sent as a transaction or as a question.
#[derive(Debug, Clone)]
pub struct Call {
    pub from: Address,
    pub to: Address,
    pub gas: u64,
    pub input: Bytes,
}

#[derive(Clone, Default)]
pub struct PretendEthereum {
    calls: Arc<Mutex<Vec<Call>>>,
}

pub fn address(label: &str) -> Address {
    Address::from_slice(&keccak256(label)[12..])
}

/// Computes a secret key from a label, so that no key is stored in the repo.
pub fn secret_key(label: &str) -> String {
    format!("{}", keccak256(label))
}

impl PretendEthereum {
    pub fn take_calls(&self) -> Vec<Call> {
        std::mem::take(&mut self.calls.lock().unwrap_or_else(PoisonError::into_inner))
    }

    /// Starts the node on a free port of this machine and returns its address.
    pub async fn start(&self) -> Result<String, Error> {
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let address = listener.local_addr()?;
        let node = self.clone();
        tokio::spawn(async move {
            while let Ok((stream, _)) = listener.accept().await {
                let node = node.clone();
                tokio::spawn(async move {
                    if let Err(e) = node.serve(stream).await {
                        eprintln!("the pretend Ethereum node closed a connection: {e}");
                    }
                });
            }
        });
        Ok(format!("http://{address}"))
    }

    async fn serve(&self, stream: TcpStream) -> Result<(), Error> {
        let mut stream = BufReader::new(stream);
        loop {
            let mut length = 0;
            loop {
                let mut line = String::new();
                if stream.read_line(&mut line).await? == 0 {
                    return Ok(());
                }
                if line.trim().is_empty() {
                    break;
                }
                if let Some((name, value)) = line.split_once(':')
                    && name.eq_ignore_ascii_case("content-length")
                {
                    length = value.trim().parse::<usize>()?.min(1 << 20);
                }
            }
            let mut body = vec![0; length];
            stream.read_exact(&mut body).await?;
            let answer = match serde_json::from_slice(&body)? {
                Value::Array(list) => {
                    Value::Array(list.iter().map(|request| self.answer(request)).collect())
                }
                request => self.answer(&request),
            }
            .to_string();
            let mut response = String::new();
            write!(
                response,
                "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\n"
            )?;
            write!(response, "content-length: {}\r\n\r\n{answer}", answer.len())?;
            stream.get_mut().write_all(response.as_bytes()).await?;
        }
    }

    fn answer(&self, request: &Value) -> Value {
        let id = &request["id"];
        match self.result(
            request["method"].as_str().unwrap_or_default(),
            &request["params"],
        ) {
            Ok(result) => json!({ "jsonrpc": "2.0", "id": id, "result": result }),
            Err(e) => {
                json!({ "jsonrpc": "2.0", "id": id, "error": { "code": -32000, "message": e.to_string() } })
            }
        }
    }

    fn result(&self, method: &str, params: &Value) -> Result<Value, Error> {
        let hash = format!("0x{}", "11".repeat(32));
        Ok(match method {
            "eth_chainId" => json!(format!("{CHAIN_ID:#x}")),
            "eth_blockNumber" => json!("0x10"),
            "eth_getTransactionCount" => json!("0x5"),
            "eth_estimateGas" => json!("0x30d40"),
            "eth_gasPrice" | "eth_maxPriorityFeePerGas" => json!("0x3b9aca00"),
            "eth_feeHistory" => json!({
                "oldestBlock": "0x6",
                "baseFeePerGas": vec!["0x3b9aca00"; 11],
                "gasUsedRatio": vec![0.5; 10],
                "reward": vec![vec!["0x3b9aca00"]; 10],
            }),
            "eth_getBlockByNumber" => Value::Null,
            // One word that reads as `true`, as the number 1 and as a hash.
            "eth_call" => {
                let input = if params[0]["input"].is_null() {
                    &params[0]["data"]
                } else {
                    &params[0]["input"]
                };
                self.keep(Call {
                    from: params[0]["from"]
                        .as_str()
                        .unwrap_or_default()
                        .parse()
                        .unwrap_or(Address::ZERO),
                    to: params[0]["to"].as_str().unwrap_or_default().parse()?,
                    gas: 0,
                    input: input.as_str().unwrap_or_default().parse()?,
                });
                json!(format!("0x{:064x}", 1))
            }
            "eth_sendRawTransaction" => {
                let raw: Bytes = params[0].as_str().unwrap_or_default().parse()?;
                let transaction = TxEnvelope::decode_2718(&mut raw.as_ref())?;
                if transaction.chain_id() != Some(CHAIN_ID)
                    || transaction.nonce() != 5
                    || !transaction.value().is_zero()
                {
                    return Err("wrong chain, nonce or value".into());
                }
                let signature = transaction.signature();
                self.keep(Call {
                    from: signature.recover_address_from_prehash(&transaction.signature_hash())?,
                    to: transaction.to().ok_or("a transaction without a contract")?,
                    gas: transaction.gas_limit(),
                    input: transaction.input().clone(),
                });
                json!(keccak256(&raw))
            }
            "eth_getTransactionReceipt" => json!({
                "transactionHash": params[0], "transactionIndex": "0x0", "blockHash": hash, "blockNumber": "0x10",
                "from": Address::ZERO, "to": Address::ZERO, "contractAddress": null,
                "cumulativeGasUsed": "0x5208", "gasUsed": "0x5208", "effectiveGasPrice": "0x3b9aca00",
                "logs": [], "logsBloom": format!("0x{}", "00".repeat(256)), "type": "0x2", "status": "0x1",
            }),
            other => return Err(format!("{other} is not supported").into()),
        })
    }

    fn keep(&self, call: Call) {
        self.calls
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push(call);
    }
}
