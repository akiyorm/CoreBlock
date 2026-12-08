use serde::{Deserialize, Serialize};

pub const PIPE_NAME: &str = r"\\.\pipe\CoreBlock.v1";

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "cmd", rename_all = "snake_case")]
pub enum Request {
    Status,
    Add {
        domain: String,
    },
    Remove {
        domain: String,
        password: Option<String>,
    },
    SetText {
        path: Option<String>,
        open_on_block: bool,
    },
    Lock {
        until: Option<i64>,
        password: String,
        cooldown_minutes: u32,
        recovery_code: Option<String>,
    },
    UnlockRequest {
        password: String,
    },
    UnlockCancel,
    SetOpenOnBlock {
        enabled: bool,
    },
    SetUpstream {
        mode: String,
        addr: Option<String>,
    },
    RestorePolicies,
    ResumePolicies,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Response {
    pub ok: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    #[serde(default)]
    pub data: serde_json::Value,
}

impl Response {
    pub fn ok(data: serde_json::Value) -> Self {
        Self {
            ok: true,
            error: None,
            data,
        }
    }

    pub fn empty() -> Self {
        Self {
            ok: true,
            error: None,
            data: serde_json::Value::Null,
        }
    }

    pub fn err(message: impl Into<String>) -> Self {
        Self {
            ok: false,
            error: Some(message.into()),
            data: serde_json::Value::Null,
        }
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct StatusData {
    pub service_ok: bool,
    pub version: String,
    pub proxy_port: u16,
    pub domains: Vec<String>,
    pub text_path: Option<String>,
    pub text_exists: bool,
    pub open_on_block: bool,
    pub locked: bool,
    pub locked_until: Option<i64>,
    pub cooldown_minutes: u32,
    pub pending_unlock_at: Option<i64>,
    #[serde(default)]
    pub requested_at: Option<i64>,
    pub pending_remaining: Option<i64>,
    pub recovery_available: bool,
    pub upstream_mode: String,
    pub upstream_active: Option<String>,
    pub policy_applied: bool,
    pub last_block_domain: Option<String>,
    pub last_block_at: i64,
    pub block_seq: u64,
    #[serde(default)]
    pub notification_domain: Option<String>,
    pub blocked_total: u64,
    pub started_at: i64,
    pub now: i64,
    pub warning: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct LockResult {
    pub recovery_code: String,
    pub unlock_at: Option<i64>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct UnlockResult {
    pub unlock_at: i64,
    pub remaining_secs: i64,
}
