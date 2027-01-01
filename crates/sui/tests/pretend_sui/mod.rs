//! A small Sui node for tests: it serves fixed objects and keeps every transaction it is asked to run.

use std::collections::BTreeMap;
use std::str::FromStr;
use std::sync::{Arc, Mutex, PoisonError};

use blake2::{Blake2s256, Digest as _};
use sui_rpc::proto::sui::rpc::v2 as proto;
use sui_rpc::proto::sui::rpc::v2::ledger_service_server::{LedgerService, LedgerServiceServer};
use sui_rpc::proto::sui::rpc::v2::state_service_server::{StateService, StateServiceServer};
use sui_rpc::proto::sui::rpc::v2::transaction_execution_service_server::{
    TransactionExecutionService, TransactionExecutionServiceServer,
};
use sui_sdk_types::{Address, Digest, ObjectReference};
use tonic::{Request, Response, Status};

type Error = Box<dyn std::error::Error>;

/// A transaction as it arrived at the node.
pub struct Sent {
    pub transaction: Vec<u8>,
    pub signature: Vec<u8>,
}

#[derive(Default)]
struct State {
    objects: BTreeMap<Address, proto::Object>,
    coins: Vec<Address>,
    tables: BTreeMap<Address, Vec<proto::DynamicField>>,
    sent: Vec<Sent>,
}

#[derive(Clone, Default)]
pub struct PretendSui {
    state: Arc<Mutex<State>>,
}

pub fn hash(label: &str) -> [u8; 32] {
    Blake2s256::digest(label.as_bytes()).into()
}

pub fn id(label: &str) -> Address {
    Address::new(hash(label))
}

/// Version and digest follow from the label, so every run sees the same objects.
pub fn reference(label: &str) -> ObjectReference {
    let version = 1_000 + u64::from(hash(label)[0]);
    ObjectReference::new(
        id(label),
        version,
        Digest::new(hash(&format!("digest of {label}"))),
    )
}

pub fn package_id() -> Address {
    id("published package")
}

fn bcs(value: Vec<u8>) -> proto::Bcs {
    let mut bcs = proto::Bcs::default();
    bcs.value = Some(value.into());
    bcs
}

fn to_proto(value: &serde_json::Value) -> prost_types::Value {
    use prost_types::value::Kind;
    let kind = match value {
        serde_json::Value::Null => Kind::NullValue(0),
        serde_json::Value::Bool(b) => Kind::BoolValue(*b),
        serde_json::Value::Number(n) => Kind::NumberValue(n.as_f64().unwrap_or_default()),
        serde_json::Value::String(s) => Kind::StringValue(s.clone()),
        serde_json::Value::Array(list) => Kind::ListValue(prost_types::ListValue {
            values: list.iter().map(to_proto).collect(),
        }),
        serde_json::Value::Object(map) => Kind::StructValue(prost_types::Struct {
            fields: map.iter().map(|(k, v)| (k.clone(), to_proto(v))).collect(),
        }),
    };
    prost_types::Value { kind: Some(kind) }
}

fn object(label: &str) -> proto::Object {
    let reference = reference(label);
    let mut object = proto::Object::default();
    object.object_id = Some(reference.object_id().to_string());
    object.version = Some(reference.version());
    object.digest = Some(reference.digest().to_string());
    object
}

impl PretendSui {
    fn with<T>(&self, action: impl FnOnce(&mut State) -> T) -> T {
        action(&mut self.state.lock().unwrap_or_else(PoisonError::into_inner))
    }

    /// Adds a shared object and returns its id without `0x`, as silvana stores ids.
    pub fn add_shared(&self, label: &str, contents: Vec<u8>, json: &serde_json::Value) -> String {
        let mut object = object(label);
        let mut owner = proto::Owner::default();
        owner.kind = Some(proto::owner::OwnerKind::Shared as i32);
        owner.version = Some(500 + u64::from(hash(label)[1]));
        object.owner = Some(owner);
        object.contents = Some(bcs(contents));
        object.json = Some(Box::new(to_proto(json)));
        self.with(|state| state.objects.insert(id(label), object));
        hex::encode(hash(label))
    }

    pub fn add_coin(&self, label: &str, balance: u64) {
        let mut object = object(label);
        let mut contents = hash(label).to_vec();
        contents.extend_from_slice(&balance.to_le_bytes());
        object.contents = Some(bcs(contents));
        object.object_type = Some("0x2::coin::Coin<0x2::sui::SUI>".to_string());
        self.with(|state| {
            state.objects.insert(id(label), object);
            state.coins.push(id(label));
        });
    }

    /// Adds an entry to a table: a field object that names the value, and the value itself.
    pub fn add_entry(&self, table: &str, key: u64, json: &serde_json::Value) {
        let (field_label, value_label) = (
            format!("field {key} of {table}"),
            format!("value {key} of {table}"),
        );
        let mut value = object(&value_label);
        value.json = Some(Box::new(to_proto(json)));
        let mut field = object(&field_label);
        field.json = Some(Box::new(to_proto(&serde_json::json!({
            "name": key.to_string(),
            "value": id(&value_label).to_string(),
        }))));
        let mut entry = proto::DynamicField::default();
        entry.field_id = Some(id(&field_label).to_string());
        entry.name = Some(bcs(key.to_le_bytes().to_vec()));
        self.with(|state| {
            state.objects.insert(id(&value_label), value);
            state.objects.insert(id(&field_label), field);
            state.tables.entry(id(table)).or_default().push(entry);
        });
    }

    pub fn take_sent(&self) -> Vec<Sent> {
        self.with(|state| std::mem::take(&mut state.sent))
    }

    /// Starts the node on a free port of this machine and returns its address.
    pub async fn start(&self) -> Result<String, Error> {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
        let address = listener.local_addr()?;
        let server = tonic::transport::Server::builder()
            .add_service(LedgerServiceServer::new(self.clone()))
            .add_service(StateServiceServer::new(self.clone()))
            .add_service(TransactionExecutionServiceServer::new(self.clone()))
            .serve_with_incoming(tonic::transport::server::TcpIncoming::from(listener));
        tokio::spawn(async move {
            if let Err(e) = server.await {
                eprintln!("the pretend Sui node stopped: {e}");
            }
        });
        Ok(format!("http://{address}"))
    }

    fn find(&self, id: Option<&str>) -> Result<proto::Object, Status> {
        let id = Address::from_str(id.unwrap_or_default())
            .map_err(|e| Status::invalid_argument(e.to_string()))?;
        self.with(|state| state.objects.get(&id).cloned())
            .ok_or_else(|| Status::not_found(format!("no object {id}")))
    }
}

/// The answer for a transaction that worked, with a fixed cost and one published package.
fn success() -> proto::ExecutedTransaction {
    let mut status = proto::ExecutionStatus::default();
    status.success = Some(true);
    let mut gas = proto::GasCostSummary::default();
    gas.computation_cost = Some(3_000_000);
    gas.storage_cost = Some(2_000_000);
    gas.storage_rebate = Some(500_000);
    gas.non_refundable_storage_fee = Some(10_000);
    let mut package = proto::ChangedObject::default();
    package.object_id = Some(package_id().to_string());
    package.input_state = Some(proto::changed_object::InputObjectState::DoesNotExist as i32);
    package.output_state = Some(proto::changed_object::OutputObjectState::PackageWrite as i32);
    let mut effects = proto::TransactionEffects::default();
    effects.status = Some(status);
    effects.gas_used = Some(gas);
    effects.changed_objects = vec![package];
    let mut executed = proto::ExecutedTransaction::default();
    executed.digest = Some(Digest::new(hash("transaction")).to_string());
    executed.effects = Some(effects);
    executed
}

#[tonic::async_trait]
impl LedgerService for PretendSui {
    async fn get_service_info(
        &self,
        _: Request<proto::GetServiceInfoRequest>,
    ) -> Result<Response<proto::GetServiceInfoResponse>, Status> {
        Ok(Response::new(proto::GetServiceInfoResponse::default()))
    }

    async fn get_object(
        &self,
        request: Request<proto::GetObjectRequest>,
    ) -> Result<Response<proto::GetObjectResponse>, Status> {
        let mut response = proto::GetObjectResponse::default();
        response.object = Some(self.find(request.get_ref().object_id.as_deref())?);
        Ok(Response::new(response))
    }

    async fn batch_get_objects(
        &self,
        request: Request<proto::BatchGetObjectsRequest>,
    ) -> Result<Response<proto::BatchGetObjectsResponse>, Status> {
        let mut response = proto::BatchGetObjectsResponse::default();
        for wanted in &request.get_ref().requests {
            let mut result = proto::GetObjectResult::default();
            result.result = Some(proto::get_object_result::Result::Object(
                self.find(wanted.object_id.as_deref())?,
            ));
            response.objects.push(result);
        }
        Ok(Response::new(response))
    }

    async fn get_transaction(
        &self,
        _: Request<proto::GetTransactionRequest>,
    ) -> Result<Response<proto::GetTransactionResponse>, Status> {
        let mut response = proto::GetTransactionResponse::default();
        response.transaction = Some(success());
        Ok(Response::new(response))
    }

    async fn batch_get_transactions(
        &self,
        _: Request<proto::BatchGetTransactionsRequest>,
    ) -> Result<Response<proto::BatchGetTransactionsResponse>, Status> {
        Err(Status::unimplemented("batch_get_transactions"))
    }

    async fn get_checkpoint(
        &self,
        _: Request<proto::GetCheckpointRequest>,
    ) -> Result<Response<proto::GetCheckpointResponse>, Status> {
        Err(Status::unimplemented("get_checkpoint"))
    }

    async fn get_epoch(
        &self,
        _: Request<proto::GetEpochRequest>,
    ) -> Result<Response<proto::GetEpochResponse>, Status> {
        let mut epoch = proto::Epoch::default();
        epoch.epoch = Some(100);
        epoch.reference_gas_price = Some(1_000);
        let mut response = proto::GetEpochResponse::default();
        response.epoch = Some(epoch);
        Ok(Response::new(response))
    }
}

#[tonic::async_trait]
impl StateService for PretendSui {
    async fn list_dynamic_fields(
        &self,
        request: Request<proto::ListDynamicFieldsRequest>,
    ) -> Result<Response<proto::ListDynamicFieldsResponse>, Status> {
        let table = Address::from_str(request.get_ref().parent.as_deref().unwrap_or_default())
            .map_err(|e| Status::invalid_argument(e.to_string()))?;
        let mut response = proto::ListDynamicFieldsResponse::default();
        response.dynamic_fields =
            self.with(|state| state.tables.get(&table).cloned().unwrap_or_default());
        Ok(Response::new(response))
    }

    async fn list_owned_objects(
        &self,
        _: Request<proto::ListOwnedObjectsRequest>,
    ) -> Result<Response<proto::ListOwnedObjectsResponse>, Status> {
        let mut response = proto::ListOwnedObjectsResponse::default();
        response.objects = self.with(|state| {
            state
                .coins
                .iter()
                .filter_map(|coin| state.objects.get(coin).cloned())
                .collect()
        });
        Ok(Response::new(response))
    }

    async fn get_coin_info(
        &self,
        _: Request<proto::GetCoinInfoRequest>,
    ) -> Result<Response<proto::GetCoinInfoResponse>, Status> {
        Err(Status::unimplemented("get_coin_info"))
    }

    async fn get_balance(
        &self,
        _: Request<proto::GetBalanceRequest>,
    ) -> Result<Response<proto::GetBalanceResponse>, Status> {
        Err(Status::unimplemented("get_balance"))
    }

    async fn list_balances(
        &self,
        _: Request<proto::ListBalancesRequest>,
    ) -> Result<Response<proto::ListBalancesResponse>, Status> {
        Err(Status::unimplemented("list_balances"))
    }
}

#[tonic::async_trait]
impl TransactionExecutionService for PretendSui {
    async fn execute_transaction(
        &self,
        request: Request<proto::ExecuteTransactionRequest>,
    ) -> Result<Response<proto::ExecuteTransactionResponse>, Status> {
        let request = request.into_inner();
        let transaction = request
            .transaction
            .and_then(|t| t.bcs)
            .and_then(|b| b.value)
            .ok_or_else(|| Status::invalid_argument("no transaction bytes"))?;
        let [signature] = request.signatures.as_slice() else {
            return Err(Status::invalid_argument("one signature expected"));
        };
        let signature = signature
            .bcs
            .as_ref()
            .and_then(|b| b.value.as_ref())
            .ok_or_else(|| Status::invalid_argument("no signature bytes"))?;
        let sent = Sent {
            transaction: transaction.to_vec(),
            signature: signature.to_vec(),
        };
        self.with(|state| state.sent.push(sent));
        let mut response = proto::ExecuteTransactionResponse::default();
        response.transaction = Some(success());
        Ok(Response::new(response))
    }

    async fn simulate_transaction(
        &self,
        _: Request<proto::SimulateTransactionRequest>,
    ) -> Result<Response<proto::SimulateTransactionResponse>, Status> {
        let mut response = proto::SimulateTransactionResponse::default();
        response.transaction = Some(success());
        Ok(Response::new(response))
    }
}
