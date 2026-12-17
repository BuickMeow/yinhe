//! 统一错误类型与 JSON 错误码。

use serde_json::{Value, json};

#[derive(Clone, Debug)]
pub struct CliError {
    pub code: &'static str,
    pub message: String,
    pub details: Option<Value>,
}

impl CliError {
    pub fn new(code: &'static str, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
            details: None,
        }
    }

    pub fn with_details(code: &'static str, message: impl Into<String>, details: Value) -> Self {
        Self {
            code,
            message: message.into(),
            details: Some(details),
        }
    }

    pub fn argument(message: impl Into<String>) -> Self {
        Self::new("argument_error", message)
    }

    pub fn argument_with(message: impl Into<String>, details: Value) -> Self {
        Self::with_details("argument_error", message, details)
    }

    pub fn read(message: impl Into<String>) -> Self {
        Self::new("read_error", message)
    }

    pub fn unsupported_format(message: impl Into<String>) -> Self {
        Self::new("unsupported_format", message)
    }

    pub fn missing_resource(message: impl Into<String>, resources: Value) -> Self {
        Self::with_details(
            "missing_resource",
            message,
            json!({ "resources": resources }),
        )
    }

    pub fn version_conflict(message: impl Into<String>, expected: &str, actual: &str) -> Self {
        Self::with_details(
            "version_conflict",
            message,
            json!({ "expected_revision": expected, "actual_revision": actual }),
        )
    }

    pub fn output_exists(message: impl Into<String>, path: &str) -> Self {
        Self::with_details("output_exists", message, json!({ "path": path }))
    }

    pub fn render(message: impl Into<String>) -> Self {
        Self::new("render_error", message)
    }

    pub fn exit_code(&self) -> i32 {
        if self.code == "argument_error"
            || self.code == "output_exists"
            || self.code == "version_conflict"
        {
            2
        } else {
            1
        }
    }

    pub fn to_json(&self) -> Value {
        let mut error = json!({
            "code": self.code,
            "message": self.message,
        });
        if let Some(details) = &self.details
            && let Value::Object(map) = details
        {
            for (k, v) in map {
                error[k] = v.clone();
            }
        }
        json!({
            "protocol": crate::PROTOCOL,
            "ok": false,
            "result": null,
            "error": error,
            "warnings": [],
        })
    }
}

pub type CliResult<T> = Result<T, CliError>;
