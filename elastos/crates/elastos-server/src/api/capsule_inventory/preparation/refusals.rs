/// Runtime-owned budget facts contain no provider text or private paths.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(in crate::api) enum PreparationBudgetRefusal {
    Cache,
    Memory,
}

impl PreparationBudgetRefusal {
    pub(in crate::api) fn public_class(self) -> &'static str {
        match self {
            Self::Cache => "cache_budget_unavailable",
            Self::Memory => "memory_budget_unavailable",
        }
    }

    pub(in crate::api) fn public_message(self) -> &'static str {
        match self {
            Self::Cache => say!("server.this_model_does_not_fit_the_local_cache"),
            Self::Memory => say!("server.this_model_exceeds_the_local_model_memory"),
        }
    }
}

impl std::fmt::Display for PreparationBudgetRefusal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.public_class())
    }
}

impl std::error::Error for PreparationBudgetRefusal {}

/// Device capacity is separate from the operator's approved model budget.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(in crate::api) enum PreparationMemoryRefusal {
    Insufficient,
    Unavailable,
}

impl PreparationMemoryRefusal {
    pub(in crate::api) fn public_class(self) -> &'static str {
        match self {
            Self::Insufficient => "model_memory_insufficient",
            Self::Unavailable => "model_memory_observation_unavailable",
        }
    }
    pub(in crate::api) fn public_message(self) -> &'static str {
        match self {
            Self::Insufficient => {
                say!("server.the_computer_that_runs_home_has_less_memory")
            }
            Self::Unavailable => {
                elastos_model_contract::MODEL_MEMORY_OBSERVATION_UNAVAILABLE_MESSAGE
            }
        }
    }
}

impl std::fmt::Display for PreparationMemoryRefusal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.public_class())
    }
}
impl std::error::Error for PreparationMemoryRefusal {}

#[derive(Debug)]
pub(in crate::api) struct PreparationRequestExpired;

impl PreparationRequestExpired {
    pub(in crate::api) fn public_class(&self) -> &'static str {
        elastos_model_contract::MODEL_REQUEST_EXPIRED_CODE
    }
    pub(in crate::api) fn public_message(&self) -> &'static str {
        elastos_model_contract::MODEL_REQUEST_EXPIRED_MESSAGE
    }
}

impl std::fmt::Display for PreparationRequestExpired {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.public_class())
    }
}

impl std::error::Error for PreparationRequestExpired {}

/// A model stays on the device while another person of this Home keeps it.
#[derive(Debug)]
pub(in crate::api) struct ModelKeptByOthers;

impl ModelKeptByOthers {
    pub(in crate::api) const CODE: &'static str = "kept_by_another_person";
    pub(in crate::api) const MESSAGE: &'static str =
        say!("server.another_person_on_this_home_keeps_this_model");
}

impl std::fmt::Display for ModelKeptByOthers {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("retirement owner is protected by another keep")
    }
}

impl std::error::Error for ModelKeptByOthers {}

/// A model stays while a live use still holds its files.
#[derive(Debug)]
pub(in crate::api) struct ModelBusy;

impl ModelBusy {
    pub(in crate::api) const CODE: &'static str = "model_busy";
    pub(in crate::api) const MESSAGE: &'static str =
        say!("server.the_model_is_busy_with_another_answer_ask");
}

impl std::fmt::Display for ModelBusy {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("retirement owner is protected")
    }
}

impl std::error::Error for ModelBusy {}
