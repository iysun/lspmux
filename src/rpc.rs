use serde_json::{Value, json};

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum RequestId {
    Number(i64),
    String(String),
}

impl RequestId {
    pub fn from_value(v: &Value) -> Option<Self> {
        match v {
            Value::Number(n) => n
                .as_i64()
                .or_else(|| n.as_u64().and_then(|u| i64::try_from(u).ok()))
                .map(Self::Number),
            Value::String(s) => Some(Self::String(s.clone())),
            _ => None,
        }
    }

    pub fn to_value(&self) -> Value {
        match self {
            Self::Number(n) => json!(n),
            Self::String(s) => json!(s),
        }
    }
}

impl std::fmt::Display for RequestId {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Number(n) => write!(f, "{n}"),
            Self::String(s) => write!(f, "{s}"),
        }
    }
}

#[derive(Debug, Clone)]
pub struct Rpc {
    pub raw: Value,
}

impl Rpc {
    pub fn from_value(raw: Value) -> Self {
        Self { raw }
    }

    pub fn request(id: RequestId, method: &str, params: Value) -> Self {
        let mut raw = json!({
            "jsonrpc": "2.0",
            "id": id.to_value(),
            "method": method,
        });
        if !params.is_null() {
            raw["params"] = params;
        }
        Self { raw }
    }

    pub fn notify(method: &str, params: Value) -> Self {
        let mut raw = json!({
            "jsonrpc": "2.0",
            "method": method,
        });
        if !params.is_null() {
            raw["params"] = params;
        }
        Self { raw }
    }

    pub fn response_ok(id: RequestId, result: Value) -> Self {
        Self {
            raw: json!({
                "jsonrpc": "2.0",
                "id": id.to_value(),
                "result": result,
            }),
        }
    }

    pub fn response_err(id: RequestId, error: Value) -> Self {
        Self {
            raw: json!({
                "jsonrpc": "2.0",
                "id": id.to_value(),
                "error": error,
            }),
        }
    }

    pub fn method_not_found(id: RequestId, method: &str) -> Self {
        Self::response_err(
            id,
            json!({
                "code": -32601,
                "message": format!("[lspmux] no servers to handle '{method}'"),
            }),
        )
    }

    pub fn id(&self) -> Option<RequestId> {
        self.raw.get("id").and_then(RequestId::from_value)
    }

    pub fn method(&self) -> Option<&str> {
        self.raw.get("method").and_then(Value::as_str)
    }

    pub fn params(&self) -> Value {
        self.raw.get("params").cloned().unwrap_or(Value::Null)
    }

    pub fn result(&self) -> Option<&Value> {
        self.raw.get("result")
    }

    pub fn error(&self) -> Option<&Value> {
        self.raw.get("error")
    }

    pub fn is_error(&self) -> bool {
        self.raw.get("error").is_some()
    }

    pub fn is_request(&self) -> bool {
        self.method().is_some() && self.id().is_some()
    }

    pub fn is_notification(&self) -> bool {
        self.method().is_some() && self.id().is_none()
    }

    pub fn is_response(&self) -> bool {
        self.method().is_none() && self.id().is_some()
    }

    pub fn payload(&self) -> Value {
        if let Some(err) = self.error() {
            err.clone()
        } else {
            self.result().cloned().unwrap_or(Value::Null)
        }
    }

    pub fn with_id(mut self, id: RequestId) -> Self {
        self.raw["id"] = id.to_value();
        self
    }
}
