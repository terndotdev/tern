//! Why a device call failed, apart from the calls, which go through the
//! backend (`server`).

use tern_core::RpcError;
use tern_protocol::device::DeviceError;

/// Why a device call failed: one of the server's device errors, or another
/// failure in its words.
#[derive(Debug, Clone, PartialEq)]
pub enum DeviceCallError {
    Device(DeviceError),
    Other(String),
}

impl From<RpcError> for DeviceCallError {
    fn from(error: RpcError) -> Self {
        match &error {
            RpcError::Failed(value) => serde_json::from_value(value.clone())
                .map(DeviceCallError::Device)
                .unwrap_or_else(|_| DeviceCallError::Other(error.to_string())),
            _ => DeviceCallError::Other(error.to_string()),
        }
    }
}
