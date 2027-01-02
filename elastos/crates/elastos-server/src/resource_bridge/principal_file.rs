//! One protected file of a person, as the bridge reads and writes it.

use std::path::Path;

use serde_json::Value;

use super::{provider_error_result, provider_ok_result, resource_error_response, PlanStep};

/// One protected file of a person.
pub(super) struct PrincipalFile<'a> {
    pub(super) data_dir: &'a Path,
    pub(super) principal_id: &'a str,
    pub(super) localhost_root: &'a str,
    pub(super) uri: &'a str,
    pub(super) path: &'a Path,
}

impl PrincipalFile<'_> {
    /// Adds to the end of the file. What somebody else added since it was read is
    /// read again, so of two that add at the same time nobody loses a word.
    pub(super) fn append(&self, content: &[u8]) -> serde_json::Value {
        use crate::auth::PrincipalRootObjectPrecondition as Before;
        const TRIES: usize = 100;
        let revision = |bytes: &[u8]| {
            crate::auth::principal_root_object_revision(self.principal_id, self.uri, bytes)
        };
        for tried in 1.. {
            let there = match self.path.is_file() {
                true => Some(crate::auth::read_principal_root_object(
                    self.data_dir,
                    self.principal_id,
                    self.localhost_root,
                    self.uri,
                    self.path,
                )),
                false => None,
            };
            let (mut bytes, before) = match there {
                Some(Ok(bytes)) => {
                    let before = revision(&bytes);
                    (bytes, Some(before))
                }
                Some(Err(err)) => return provider_error_result("read_failed", &err.to_string()),
                None => (Vec::new(), None),
            };
            bytes.extend_from_slice(content);
            let written = crate::auth::write_principal_root_object_if_revision(
                self.data_dir,
                self.principal_id,
                self.localhost_root,
                self.uri,
                self.path,
                &bytes,
                before.as_deref().map_or(Before::Absent, Before::Revision),
            );
            return match written {
                Ok(()) => provider_ok_result(serde_json::json!({
                    "bytes_written": content.len(),
                    "revision": revision(&bytes),
                })),
                Err(err) if err.is::<crate::auth::PrincipalRootObjectWriteConflict>() => {
                    if tried < TRIES {
                        continue;
                    }
                    provider_error_result("revision_conflict", &err.to_string())
                }
                Err(err) => provider_error_result("write_failed", &err.to_string()),
            };
        }
        unreachable!("the last try gives an answer")
    }
}

/// Reads or writes the file of a step whose plan names a file of the owner.
pub(super) fn for_plan(
    step: &PlanStep,
    (data_dir, principal_id, localhost_root, uri): (&Path, &str, &str, &str),
    operation: &str,
    request: &Value,
) -> Value {
    let Some(path) = elastos_common::localhost::rooted_localhost_fs_path(data_dir, uri) else {
        return resource_error_response(
            "invalid_localhost_path",
            "invalid principal-root object path",
        );
    };
    let file = crate::api::gateway::PlanFile {
        data_dir,
        principal_id,
        localhost_root,
        uri,
        path: &path,
    };
    file.used_by(
        &step.data_dir,
        &step.owner_id,
        &step.request_id,
        operation,
        request,
    )
}

/// A step whose plan names a file of the owner goes on from here only as a
/// question that the model provider keeps off its disk.
pub(super) fn left_over(request: &Value) -> Option<Value> {
    let step = super::current_plan_step().filter(|step| step.private)?;
    let id = request["runtime_binding"]["request_id"].as_str();
    let private = id.is_some_and(elastos_model_contract::is_private_model_request);
    if step.asks_model.is_some() && private {
        return None;
    }
    Some(resource_error_response(
        "plan_file_not_named",
        "this plan cannot open that file",
    ))
}
