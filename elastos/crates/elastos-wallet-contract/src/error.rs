use std::fmt;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ContractError(pub(super) String);

impl ContractError {
    pub(super) fn new(message: impl Into<String>) -> Self {
        Self(message.into())
    }
}

impl fmt::Display for ContractError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.0)
    }
}

impl std::error::Error for ContractError {}

impl From<serde_json::Error> for ContractError {
    fn from(error: serde_json::Error) -> Self {
        Self::new(format!("invalid Wallet Bus JSON: {error}"))
    }
}

pub type ContractResult<T> = Result<T, ContractError>;
