// Home and the component compile the same document model, without a new package.
use elastos_common::document_model as model;

use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Weak};
use std::time::{SystemTime, UNIX_EPOCH};

use anyhow::{anyhow, bail};
use elastos_common::localhost::rooted_localhost_fs_path;
use elastos_runtime::provider::{
    Provider, ProviderError, ProviderRegistry, ResourceRequest, ResourceResponse,
};
use rand::RngCore;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};

pub(crate) const DOCUMENT_URI_MAX_BYTES: usize = 4096;

const DOCUMENTS_SCHEMA: &str = "elastos.document/v2";
const DOCUMENTS_DEFAULT_TITLE: &str = "Untitled";
const DOCUMENT_CHANGED: &str = say!("server.document_changed_since_it_was_read_read_the");
/// The most plain files the Documents list shows from the Documents folder.
const DOCUMENTS_FOLDER_FILES_LIMIT: usize = 500;
/// The most folder entries of any kind one summary reads while finding them.
const DOCUMENTS_FOLDER_ENTRIES_LIMIT: usize = 5_000;

pub use crate::document_types::{
    DocumentsDocumentView, DocumentsImportChatAttachmentRequest, DocumentsListItem,
    DocumentsPublishExport, DocumentsPublishRecord, DocumentsPublishResponse, DocumentsSaveRequest,
    DocumentsUnpublishResponse,
};

/// A plain `.md` or `.txt` file in the user's Documents folder (or a folder in
/// it) that has no Documents object, such as a file made in Library. Documents
/// lists it and opens it as a Library file; listing imports nothing.
#[derive(Debug, Clone, Serialize)]
struct DocumentsFolderFile {
    uri: String,
    name: String,
    path: String,
    updated_at: u64,
}

#[derive(Debug, Clone, Serialize)]
struct DocumentsSummary {
    documents: Vec<DocumentsListItem>,
    files: Vec<DocumentsFolderFile>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct DocumentsMetadata {
    pub schema: String,
    pub doc_did: String,
    pub principal_id: String,
    pub owner_did: String,
    pub title: String,
    pub file_name: String,
    pub working_copy_uri: String,
    pub created_at: u64,
    pub updated_at: u64,
    #[serde(default)]
    pub latest_published_cid: Option<String>,
    #[serde(default)]
    pub publish_history: Vec<DocumentsPublishRecord>,
    #[serde(default)]
    pub source: Option<DocumentsSource>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
struct DocumentsSource {
    pub app: String,
    pub kind: String,
    pub id: String,
    #[serde(default)]
    pub mime: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case", deny_unknown_fields)]
enum DocumentsProviderRequest {
    Summary {
        principal_id: String,
    },
    Create {
        principal_id: String,
        #[serde(default)]
        title: Option<String>,
    },
    Get {
        principal_id: String,
        doc_did: String,
    },
    Save {
        principal_id: String,
        doc_did: String,
        title: String,
        body: String,
        if_revision: String,
    },
    SaveAs {
        principal_id: String,
        doc_did: String,
        #[serde(default)]
        title: Option<String>,
        #[serde(default)]
        file_name: Option<String>,
        body: String,
    },
    ImportChatAttachment {
        principal_id: String,
        attachment_id: String,
        file_name: String,
        #[serde(default)]
        mime: Option<String>,
        body: String,
    },
    Delete {
        principal_id: String,
        doc_did: String,
    },
    Publish {
        principal_id: String,
        doc_did: String,
    },
    Unpublish {
        principal_id: String,
        doc_did: String,
    },
}

pub struct DocumentsProvider {
    data_dir: PathBuf,
    registry: Weak<ProviderRegistry>,
}

impl DocumentsProvider {
    pub fn new(data_dir: PathBuf, registry: Weak<ProviderRegistry>) -> Self {
        Self { data_dir, registry }
    }
}

#[async_trait::async_trait]
impl Provider for DocumentsProvider {
    async fn handle(&self, _request: ResourceRequest) -> Result<ResourceResponse, ProviderError> {
        Err(ProviderError::Provider(
            "documents provider does not support URI resource routing; use raw operations".into(),
        ))
    }

    fn schemes(&self) -> Vec<&'static str> {
        vec!["documents"]
    }

    fn name(&self) -> &'static str {
        "documents-provider"
    }

    async fn send_raw(&self, request: &Value) -> Result<Value, ProviderError> {
        let data_dir = self.data_dir.clone();
        let request = match serde_json::from_value::<DocumentsProviderRequest>(request.clone()) {
            Ok(request) => request,
            Err(err) => return Ok(provider_error("invalid_request", &err.to_string())),
        };

        let result = match request {
            DocumentsProviderRequest::Publish {
                principal_id,
                doc_did,
            } => {
                let Some(registry) = self.registry.upgrade() else {
                    return Ok(provider_error(
                        "documents_error",
                        "documents provider registry unavailable",
                    ));
                };
                documents_publish_via_provider_plane(&data_dir, &registry, &principal_id, &doc_did)
                    .await
                    .map(|published| json!(published))
            }
            DocumentsProviderRequest::Unpublish {
                principal_id,
                doc_did,
            } => {
                let Some(registry) = self.registry.upgrade() else {
                    return Ok(provider_error(
                        "documents_error",
                        "documents provider registry unavailable",
                    ));
                };
                documents_unpublish_via_provider_plane(
                    &data_dir,
                    &registry,
                    &principal_id,
                    &doc_did,
                )
                .await
                .map(|unpublished| json!(unpublished))
            }
            request => tokio::task::spawn_blocking(move || {
                handle_provider_request_inner(&data_dir, request)
            })
            .await
            .map_err(|err| anyhow!("documents provider task failed: {err}"))
            .and_then(|result| result),
        };

        Ok(match result {
            Ok(data) => provider_ok(data),
            Err(err) => provider_error("documents_error", &documents_operation_error_message(err)),
        })
    }
}

pub struct DocumentsClient {
    registry: Arc<ProviderRegistry>,
    principal_id: String,
}

impl DocumentsClient {
    pub fn for_principal(registry: Arc<ProviderRegistry>, principal_id: impl Into<String>) -> Self {
        Self {
            registry,
            principal_id: principal_id.into(),
        }
    }

    pub async fn summary(&self) -> anyhow::Result<Vec<DocumentsListItem>> {
        #[derive(Deserialize)]
        struct SummaryData {
            documents: Vec<DocumentsListItem>,
        }

        let data = self.request(json!({ "op": "summary" })).await?;
        Ok(serde_json::from_value::<SummaryData>(data)?.documents)
    }

    pub async fn create(&self, title: Option<&str>) -> anyhow::Result<DocumentsDocumentView> {
        #[derive(Deserialize)]
        struct DocumentData {
            document: DocumentsDocumentView,
        }

        let data = self
            .request(json!({
                "op": "create",
                "title": title,
            }))
            .await?;
        Ok(serde_json::from_value::<DocumentData>(data)?.document)
    }

    pub async fn get(&self, doc_did: &str) -> anyhow::Result<DocumentsDocumentView> {
        #[derive(Deserialize)]
        struct DocumentData {
            document: DocumentsDocumentView,
        }

        let data = self
            .request(json!({
                "op": "get",
                "doc_did": doc_did,
            }))
            .await?;
        Ok(serde_json::from_value::<DocumentData>(data)?.document)
    }

    pub async fn save(
        &self,
        doc_did: &str,
        title: &str,
        body: &str,
        if_revision: &str,
    ) -> anyhow::Result<DocumentsDocumentView> {
        #[derive(Deserialize)]
        struct DocumentData {
            document: DocumentsDocumentView,
        }

        let data = self
            .request(json!({
                "op": "save",
                "doc_did": doc_did,
                "title": title,
                "body": body,
                "if_revision": if_revision,
            }))
            .await?;
        Ok(serde_json::from_value::<DocumentData>(data)?.document)
    }

    pub async fn save_as(
        &self,
        doc_did: &str,
        title: Option<&str>,
        file_name: Option<&str>,
        body: &str,
    ) -> anyhow::Result<DocumentsDocumentView> {
        #[derive(Deserialize)]
        struct DocumentData {
            document: DocumentsDocumentView,
        }

        let data = self
            .request(json!({
                "op": "save_as",
                "doc_did": doc_did,
                "title": title,
                "file_name": file_name,
                "body": body,
            }))
            .await?;
        Ok(serde_json::from_value::<DocumentData>(data)?.document)
    }

    pub async fn publish(&self, doc_did: &str) -> anyhow::Result<DocumentsPublishResponse> {
        let data = self
            .request(json!({
                "op": "publish",
                "doc_did": doc_did,
            }))
            .await?;
        Ok(serde_json::from_value::<DocumentsPublishResponse>(data)?)
    }

    pub async fn unpublish(&self, doc_did: &str) -> anyhow::Result<DocumentsUnpublishResponse> {
        let data = self
            .request(json!({
                "op": "unpublish",
                "doc_did": doc_did,
            }))
            .await?;
        Ok(serde_json::from_value::<DocumentsUnpublishResponse>(data)?)
    }

    pub async fn delete(&self, doc_did: &str) -> anyhow::Result<()> {
        let _ = self
            .request(json!({
                "op": "delete",
                "doc_did": doc_did,
            }))
            .await?;
        Ok(())
    }

    async fn request(&self, request: Value) -> anyhow::Result<Value> {
        let mut request = request;
        request["principal_id"] = Value::String(self.principal_id.clone());
        let response = self
            .registry
            .send_raw("documents", &request)
            .await
            .map_err(|err| anyhow!("documents provider unavailable: {}", err))?;
        parse_provider_response(response)
    }
}

fn parse_provider_response(response: Value) -> anyhow::Result<Value> {
    match response.get("status").and_then(|value| value.as_str()) {
        Some("ok") => Ok(response.get("data").cloned().unwrap_or(Value::Null)),
        Some("error") => bail!(
            "{}",
            response
                .get("message")
                .and_then(|value| value.as_str())
                .unwrap_or("documents provider error")
        ),
        _ => bail!("invalid documents provider response"),
    }
}

fn provider_ok(data: Value) -> Value {
    json!({
        "status": "ok",
        "data": data,
    })
}

fn provider_error(code: &str, message: &str) -> Value {
    json!({
        "status": "error",
        "code": code,
        "message": message,
    })
}

fn handle_provider_request_inner(
    data_dir: &Path,
    request: DocumentsProviderRequest,
) -> anyhow::Result<Value> {
    match request {
        DocumentsProviderRequest::Summary { principal_id } => Ok(serde_json::to_value(
            documents_load_summary(data_dir, &principal_id)?,
        )?),
        DocumentsProviderRequest::Create {
            principal_id,
            title,
        } => Ok(json!({
            "document": documents_create_local(data_dir, &principal_id, title.as_deref())?,
        })),
        DocumentsProviderRequest::Get {
            principal_id,
            doc_did,
        } => Ok(json!({
            "document": documents_load_document(data_dir, &principal_id, &doc_did)?,
        })),
        DocumentsProviderRequest::Save {
            principal_id,
            doc_did,
            title,
            body,
            if_revision,
        } => Ok(json!({
            "document": documents_save_local(data_dir, &principal_id, &doc_did, DocumentsSaveRequest { title, body, if_revision })?,
        })),
        DocumentsProviderRequest::SaveAs {
            principal_id,
            doc_did,
            title,
            file_name,
            body,
        } => Ok(json!({
            "document": documents_save_as_local(
                data_dir,
                &principal_id,
                &doc_did,
                title.as_deref(),
                file_name.as_deref(),
                &body,
            )?,
        })),
        DocumentsProviderRequest::ImportChatAttachment {
            principal_id,
            attachment_id,
            file_name,
            mime,
            body,
        } => Ok(json!({
            "document": documents_import_chat_attachment_local(
                data_dir,
                &principal_id,
                DocumentsImportChatAttachmentRequest {
                    attachment_id,
                    file_name,
                    mime,
                    body,
                },
            )?,
        })),
        DocumentsProviderRequest::Delete {
            principal_id,
            doc_did,
        } => {
            documents_delete_local(data_dir, &principal_id, &doc_did)?;
            Ok(json!({}))
        }
        DocumentsProviderRequest::Publish { .. } | DocumentsProviderRequest::Unpublish { .. } => {
            bail!("publish operations require the async provider plane")
        }
    }
}

async fn documents_publish_via_provider_plane(
    data_dir: &Path,
    registry: &ProviderRegistry,
    principal_id: &str,
    doc_did: &str,
) -> anyhow::Result<DocumentsPublishResponse> {
    let export = documents_export_publish(data_dir, principal_id, doc_did)?;

    let (bundle, share_meta) = documents_static_bundle(&export)?;
    let content_digest = share_meta.content_digest.clone();
    if let Some(existing) = documents_existing_publish_response(&export, &content_digest) {
        return Ok(existing);
    }

    let cid = content_publish_directory_via_provider(
        registry,
        bundle.path(),
        &export.doc_did,
        &export.owner_did,
    )
    .await?;
    let published_at = share_meta.created_at;
    documents_finish_publish(
        data_dir,
        principal_id,
        &export.doc_did,
        &cid,
        published_at,
        &content_digest,
    )?;

    Ok(DocumentsPublishResponse {
        uri: format!("elastos://{cid}"),
        route: format!("/s/{cid}/"),
        cid,
        published_at,
    })
}

async fn documents_unpublish_via_provider_plane(
    data_dir: &Path,
    registry: &ProviderRegistry,
    principal_id: &str,
    doc_did: &str,
) -> anyhow::Result<DocumentsUnpublishResponse> {
    let metadata = {
        let objects = crate::auth::PrincipalRootObjectMutation::acquire(data_dir)?;
        documents_load_metadata_for_principal(&objects, principal_id, doc_did)?
    };
    let cid = metadata
        .latest_published_cid
        .clone()
        .ok_or_else(|| anyhow!("document is not published"))?;

    content_unpublish_via_provider(registry, &cid, doc_did, &metadata.owner_did).await?;
    documents_unpublish_local(data_dir, principal_id, doc_did)?;

    Ok(DocumentsUnpublishResponse {
        uri: format!("elastos://{cid}"),
        cid,
    })
}

fn documents_existing_publish_response(
    export: &DocumentsPublishExport,
    content_digest: &str,
) -> Option<DocumentsPublishResponse> {
    if export.latest_published_content_digest.as_deref()? != content_digest {
        return None;
    }
    let cid = export.latest_published_cid.clone()?;
    Some(DocumentsPublishResponse {
        uri: format!("elastos://{cid}"),
        route: format!("/s/{cid}/"),
        cid,
        published_at: export.latest_published_at.unwrap_or_default(),
    })
}

async fn content_publish_directory_via_provider(
    registry: &ProviderRegistry,
    dir: &Path,
    object_did: &str,
    publisher_did: &str,
) -> anyhow::Result<String> {
    crate::content::publish_directory_via_provider_with_kind(
        registry,
        dir,
        "document",
        Some(object_did),
        Some(publisher_did),
    )
    .await
}

async fn content_unpublish_via_provider(
    registry: &ProviderRegistry,
    cid: &str,
    object_did: &str,
    publisher_did: &str,
) -> anyhow::Result<()> {
    let response = registry
        .send_raw(
            "content",
            &json!({
                "op": "unpublish",
                "cid": cid,
                "object_did": object_did,
                "publisher_did": publisher_did,
            }),
        )
        .await
        .map_err(|err| anyhow!("content provider unavailable: {err}"))?;
    content_response_ok(&response, "content unpublish")
}

fn content_response_ok(response: &Value, operation: &str) -> anyhow::Result<()> {
    if response.get("status").and_then(|status| status.as_str()) == Some("error") {
        let message = response
            .get("message")
            .and_then(|message| message.as_str())
            .unwrap_or("unknown error");
        bail!("{operation} failed: {message}");
    }
    Ok(())
}

fn documents_operation_error_message(err: anyhow::Error) -> String {
    let text = err.to_string();
    if text.contains("content provider unavailable")
        || text.contains("No provider for scheme: content")
        || text.contains("no provider for scheme: content")
        || text.contains("content provider")
        || text.contains("ipfs provider unavailable")
        || text.contains("No provider for scheme: ipfs")
        || text.contains("no provider for scheme: ipfs")
        || text.contains("ipfs-provider")
    {
        return say!("server.publishing_is_unavailable_on_this_device").to_string();
    }
    text
}

fn documents_bundle_name_reserved(file_name: &str) -> bool {
    matches!(
        file_name.to_ascii_lowercase().as_str(),
        "index.html" | "_share.json" | "_elastos_object.json"
    )
}

fn documents_raw_publish_allowed(file_name: &str) -> bool {
    !file_name.is_empty()
        && !file_name.contains(['/', '\\', '\0'])
        && !file_name.contains("..")
        && (file_name.to_ascii_lowercase().ends_with(".md")
            || file_name.to_ascii_lowercase().ends_with(".txt"))
}

fn documents_static_bundle(
    export: &DocumentsPublishExport,
) -> anyhow::Result<(tempfile::TempDir, crate::shares::ShareMeta)> {
    if documents_bundle_name_reserved(&export.file_name) {
        bail!("reserved document bundle file name");
    }
    let page = documents_static_page(&export.body)?;
    let bundle = tempfile::Builder::new()
        .prefix("elastos-documents-share-")
        .tempdir()?;
    std::fs::write(bundle.path().join("index.html"), &page)?;
    let mut contents = vec![("index.html".to_string(), page.into_bytes())];
    if documents_raw_publish_allowed(&export.file_name) {
        std::fs::write(bundle.path().join(&export.file_name), &export.body)?;
        contents.push((export.file_name.clone(), export.body.as_bytes().to_vec()));
    }
    let meta = crate::shares::ShareMeta {
        schema: "elastos.share.meta/v1".to_string(),
        share_id: export.doc_did.clone(),
        version: export.next_version,
        prev: export.latest_published_cid.clone(),
        created_at: now_ts(),
        content_digest: crate::shares::compute_content_digest(&contents)?,
        author_did: Some(export.owner_did.clone()),
    };
    std::fs::write(
        bundle.path().join("_share.json"),
        serde_json::to_string_pretty(&meta)? + "\n",
    )?;
    Ok((bundle, meta))
}

fn documents_escape_html(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&#39;")
}

fn documents_static_spans(spans: &[model::Span]) -> String {
    spans
        .iter()
        .map(|span| {
            let text = documents_escape_html(&span.text);
            match span.style {
                model::Style::Plain => text,
                model::Style::Strong => format!("<strong>{text}</strong>"),
                model::Style::Em => format!("<em>{text}</em>"),
                model::Style::Code => format!("<code>{text}</code>"),
            }
        })
        .collect()
}

fn documents_static_html(content: &str) -> String {
    include_str!("documents-static.html").replace("{{content}}", content)
}

/// Why a page of several files is refused. `name` is the first file without room.
fn documents_share_full(name: &str) -> anyhow::Error {
    anyhow!(
        say!("server.these_files_are_too_long_to_share_as_one_page"),
        max_blocks = model::MAX_BLOCKS,
        name = name
    )
}

/// Renders one Markdown body and counts its blocks against `remaining`.
/// The shared cap is [`model::MAX_BLOCKS`] across every file in one page.
/// A refusal calls the document `name`.
fn documents_static_blocks(
    name: &str,
    body: &str,
    remaining: &mut usize,
) -> anyhow::Result<String> {
    use model::Block;
    let blocks = model::blocks(model::Kind::Markdown, body).map_err(|_| {
        anyhow!(
            say!("server.name_is_too_long_to_publish_one_document"),
            name = name,
            max_blocks = model::MAX_BLOCKS,
            max_list_items = model::MAX_LIST_ITEMS,
            max_spans = model::MAX_SPANS
        )
    })?;
    if blocks.len() > *remaining {
        return Err(documents_share_full(name));
    }
    *remaining -= blocks.len();
    let mut content = String::new();
    for block in blocks {
        content.push_str(&match block {
            Block::Heading { level, spans } => {
                let level = level.clamp(1, 6);
                format!("<h{level}>{}</h{level}>", documents_static_spans(&spans))
            }
            Block::Paragraph { spans } => format!("<p>{}</p>", documents_static_spans(&spans)),
            Block::List { ordered, items } => {
                let tag = if ordered { "ol" } else { "ul" };
                let items: String = items
                    .iter()
                    .map(|spans| format!("<li>{}</li>", documents_static_spans(spans)))
                    .collect();
                format!("<{tag}>{items}</{tag}>")
            }
            Block::Code { text } => {
                format!("<pre><code>{}</code></pre>", documents_escape_html(&text))
            }
            Block::Quote { spans } => format!(
                "<blockquote><p>{}</p></blockquote>",
                documents_static_spans(&spans)
            ),
            Block::Rule => "<hr>".to_string(),
        });
        content.push('\n');
    }
    Ok(content)
}

/// Render a read-only document for publication or an admitted CLI preview.
pub fn documents_static_page(body: &str) -> anyhow::Result<String> {
    let mut remaining = model::MAX_BLOCKS;
    let content = documents_static_blocks("This document", body, &mut remaining)?;
    Ok(documents_static_html(&content))
}

/// Static page for `elastos share`. One file is the same page as a published
/// document. Several files share one [`model::MAX_BLOCKS`] cap. Each file's
/// heading counts as one block, then its body. Non-UTF-8 input never reaches here.
pub(crate) fn documents_static_share_page(files: &[(String, String)]) -> anyhow::Result<String> {
    if files.is_empty() {
        anyhow::bail!("No markdown files to share");
    }
    let mut remaining = model::MAX_BLOCKS;
    if let [(path, body)] = files {
        let content = documents_static_blocks(&format!("{path:?}"), body, &mut remaining)?;
        return Ok(documents_static_html(&content));
    }
    let mut content = String::new();
    for (path, body) in files {
        let name = format!("{path:?}");
        if remaining == 0 {
            return Err(documents_share_full(&name));
        }
        remaining -= 1;
        content.push_str("<h2>");
        content.push_str(&documents_escape_html(path));
        content.push_str("</h2>\n");
        content.push_str(&documents_static_blocks(&name, body, &mut remaining)?);
    }
    Ok(documents_static_html(&content))
}

fn now_ts() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

fn documents_validate_principal_id(principal_id: &str) -> anyhow::Result<&str> {
    if principal_id != principal_id.trim()
        || principal_id.is_empty()
        || principal_id
            .chars()
            .any(|ch| ch.is_ascii_control() || ch.is_ascii_whitespace())
    {
        bail!("invalid principal");
    }
    Ok(principal_id)
}

fn documents_principal_root_uri(data_dir: &Path, principal_id: &str) -> anyhow::Result<String> {
    documents_validate_principal_id(principal_id)?;
    Ok(
        crate::auth::ResolvedPrincipalRoot::resolve(data_dir, data_dir, principal_id)?
            .localhost_root()
            .to_string(),
    )
}

pub(crate) fn principal_root_protected_object_inventory(
    localhost_root: &str,
) -> Vec<crate::auth::PrincipalRootProtectedObjectDeclarationV1> {
    vec![
        crate::auth::PrincipalRootProtectedObjectDeclarationV1::root(format!(
            "{localhost_root}/Documents"
        )),
    ]
}

fn documents_root(data_dir: &Path, principal_id: &str) -> anyhow::Result<PathBuf> {
    let root_uri = documents_principal_root_uri(data_dir, principal_id)?;
    let rooted_path = root_uri
        .strip_prefix("localhost://")
        .ok_or_else(|| anyhow!("invalid documents root"))?;
    rooted_localhost_fs_path(data_dir, &format!("{rooted_path}/Documents"))
        .ok_or_else(|| anyhow!("invalid documents root"))
}

fn documents_metadata_root(data_dir: &Path) -> anyhow::Result<PathBuf> {
    rooted_localhost_fs_path(data_dir, "ElastOS/Documents")
        .ok_or_else(|| anyhow!("invalid document metadata root"))
}

/// Where the records of all documents of this Home lie.
#[cfg(unix)]
pub(crate) fn records_folder(data_dir: &Path) -> anyhow::Result<PathBuf> {
    documents_metadata_root(data_dir)
}

/// The record folder of each document of this person, also of one whose text is
/// gone. A record that cannot be read belongs to nobody that Home could name.
#[cfg(unix)]
pub(crate) fn records_of(
    data_dir: &Path,
    principal_id: &str,
) -> anyhow::Result<Vec<(String, PathBuf)>> {
    let entries = match std::fs::read_dir(documents_metadata_root(data_dir)?) {
        Ok(entries) => entries,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => return Err(error.into()),
    };
    let mut found = Vec::new();
    for entry in entries {
        let folder = entry?.path();
        let Ok(bytes) = std::fs::read(folder.join("document.json")) else {
            continue;
        };
        let Ok(metadata) = serde_json::from_slice::<DocumentsMetadata>(&bytes) else {
            continue;
        };
        let name = folder.file_name().and_then(|name| name.to_str());
        if metadata.principal_id == principal_id && name == Some(metadata.doc_did.as_str()) {
            found.push((metadata.doc_did, folder));
        }
    }
    found.sort();
    Ok(found)
}

fn documents_metadata_path(data_dir: &Path, doc_did: &str) -> anyhow::Result<PathBuf> {
    let doc_did = documents_validate_doc_did(doc_did)?;
    Ok(documents_metadata_root(data_dir)?
        .join(doc_did)
        .join("document.json"))
}

fn documents_working_copy_uri(
    data_dir: &Path,
    principal_id: &str,
    file_name: &str,
) -> anyhow::Result<String> {
    Ok(format!(
        "{}/Documents/{file_name}",
        documents_principal_root_uri(data_dir, principal_id)?
    ))
}

fn documents_object_uri(doc_did: &str) -> String {
    format!("localhost://ElastOS/Documents/{doc_did}")
}

fn documents_validate_doc_did(doc_did: &str) -> anyhow::Result<&str> {
    if doc_did != doc_did.trim() {
        bail!("invalid document DID");
    }
    if !doc_did.starts_with("did:") {
        bail!("invalid document DID");
    }
    if doc_did.contains('/')
        || doc_did.contains('\\')
        || doc_did.split(':').any(str::is_empty)
        || doc_did
            .chars()
            .any(|ch| ch.is_ascii_control() || ch.is_ascii_whitespace())
    {
        bail!("invalid document DID");
    }
    if doc_did
        .split(':')
        .any(|segment| segment == "." || segment == "..")
        || doc_did.contains("..")
    {
        bail!("invalid document DID");
    }
    Ok(doc_did)
}

fn documents_normalize_title(title: Option<&str>, default_title: &str) -> String {
    title
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .unwrap_or(default_title)
        .to_string()
}

fn documents_slugify_file_name(title: &str) -> String {
    let mut slug = String::new();
    let mut previous_dash = false;
    for ch in title.chars() {
        if ch.is_ascii_alphanumeric() {
            slug.push(ch.to_ascii_lowercase());
            previous_dash = false;
        } else if !previous_dash {
            slug.push('-');
            previous_dash = true;
        }
    }
    let slug = slug.trim_matches('-');
    let slug = if slug.is_empty() {
        "untitled".to_string()
    } else {
        slug.to_string()
    };
    format!("{slug}.md")
}

fn documents_validate_file_name(file_name: &str) -> anyhow::Result<String> {
    let trimmed = file_name.trim();
    if trimmed.is_empty() {
        bail!("file name must not be empty");
    }
    if trimmed.contains('/') || trimmed.contains('\\') || trimmed == "." || trimmed == ".." {
        bail!("invalid document file name");
    }
    let normalized = if trimmed.to_ascii_lowercase().ends_with(".md") {
        trimmed.to_string()
    } else {
        format!("{trimmed}.md")
    };
    Ok(normalized)
}

fn documents_validate_import_file_name(file_name: &str) -> anyhow::Result<String> {
    let trimmed = file_name.trim();
    if trimmed.is_empty() {
        bail!("file name must not be empty");
    }
    if trimmed.contains('/')
        || trimmed.contains('\\')
        || trimmed == "."
        || trimmed == ".."
        || trimmed.chars().any(|ch| ch.is_ascii_control())
    {
        bail!("invalid document file name");
    }
    if trimmed.contains('.') {
        Ok(trimmed.to_string())
    } else {
        documents_validate_file_name(trimmed)
    }
}

fn documents_reserve_file_name(docs_root: &Path, requested: &str) -> anyhow::Result<String> {
    let requested = documents_validate_file_name(requested)?;
    let stem = requested.strip_suffix(".md").unwrap_or(&requested);
    Ok(documents_free_name(docs_root, &requested, stem, ".md"))
}

fn documents_reserve_import_file_name(docs_root: &Path, requested: &str) -> anyhow::Result<String> {
    let requested = documents_validate_import_file_name(requested)?;
    let (stem, suffix) = requested
        .rsplit_once('.')
        .filter(|(stem, ext)| !stem.is_empty() && !ext.is_empty())
        .map(|(stem, ext)| (stem, format!(".{ext}")))
        .unwrap_or_else(|| (requested.as_str(), String::new()));
    Ok(documents_free_name(docs_root, &requested, stem, &suffix))
}

fn documents_free_name(docs_root: &Path, requested: &str, stem: &str, suffix: &str) -> String {
    let mut counter = 1usize;
    let mut candidate = requested.to_string();
    while docs_root.join(&candidate).exists() {
        counter += 1;
        candidate = format!("{stem}-{counter}{suffix}");
    }
    candidate
}

fn documents_generate_did() -> String {
    let mut secret = [0u8; 32];
    rand::thread_rng().fill_bytes(&mut secret);
    let (_signing_key, did) = elastos_identity::derive_did(&secret);
    did
}

fn documents_load_metadata(
    objects: &crate::auth::PrincipalRootObjectMutation<'_>,
    doc_did: &str,
) -> anyhow::Result<DocumentsMetadata> {
    let data_dir = objects.data_dir();
    let path = documents_metadata_path(data_dir, doc_did)?;
    let bytes =
        std::fs::read(&path).map_err(|err| anyhow!("document metadata not found: {err}"))?;
    let metadata = serde_json::from_slice::<DocumentsMetadata>(&bytes)?;
    if metadata.schema != DOCUMENTS_SCHEMA {
        bail!("unsupported document schema");
    }
    Ok(metadata)
}

fn documents_load_metadata_for_principal(
    objects: &crate::auth::PrincipalRootObjectMutation<'_>,
    principal_id: &str,
    doc_did: &str,
) -> anyhow::Result<DocumentsMetadata> {
    documents_validate_principal_id(principal_id)?;
    let metadata = documents_load_metadata(objects, doc_did)?;
    if metadata.principal_id != principal_id {
        bail!("document does not belong to this principal");
    }
    Ok(metadata)
}

fn documents_save_metadata(
    objects: &crate::auth::PrincipalRootObjectMutation<'_>,
    metadata: &DocumentsMetadata,
) -> anyhow::Result<()> {
    let data_dir = objects.data_dir();
    let path = documents_metadata_path(data_dir, &metadata.doc_did)?;
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    // The two atomic writes save their immediate folders. Make the paths
    // to the text and to its record durable before the record is written.
    let folder = documents_root(data_dir, &metadata.principal_id)?;
    elastos_common::durable_file::confirm(data_dir, &folder)?;
    elastos_common::durable_file::confirm(data_dir, &path)?;
    objects.atomic_file(&path, &serde_json::to_vec_pretty(metadata)?)
}

fn documents_load_body(
    objects: &crate::auth::PrincipalRootObjectMutation<'_>,
    principal_id: &str,
    metadata: &DocumentsMetadata,
) -> anyhow::Result<String> {
    let data_dir = objects.data_dir();
    let body = objects
        .read(
            principal_id,
            &documents_principal_root_uri(data_dir, principal_id)?,
            &metadata.working_copy_uri,
            &documents_body_path(data_dir, principal_id, &metadata.file_name)?,
        )
        .map_err(|err| anyhow!("document body not found: {err}"))?;
    String::from_utf8(body).map_err(|err| anyhow!("document body is not valid UTF-8: {err}"))
}

fn documents_body_path(
    data_dir: &Path,
    principal_id: &str,
    file_name: &str,
) -> anyhow::Result<PathBuf> {
    Ok(documents_root(data_dir, principal_id)?.join(file_name))
}

/// The text in place of the `previous` one. Library can save the same file since
/// that was read, and then that stays.
fn documents_write_body(
    objects: &crate::auth::PrincipalRootObjectMutation<'_>,
    principal_id: &str,
    file_name: &str,
    previous: &str,
    body: &str,
) -> anyhow::Result<()> {
    let data_dir = objects.data_dir();
    let working_copy_uri = documents_working_copy_uri(data_dir, principal_id, file_name)?;
    let written = objects.write_over(
        principal_id,
        &documents_principal_root_uri(data_dir, principal_id)?,
        &working_copy_uri,
        &documents_body_path(data_dir, principal_id, file_name)?,
        previous.as_bytes(),
        body.as_bytes(),
    );
    written.map_err(
        |error| match error.is::<crate::auth::PrincipalRootObjectWriteConflict>() {
            true => anyhow!(DOCUMENT_CHANGED),
            false => error,
        },
    )
}

/// The text of a new document. Library can save a file with this name since it
/// was looked for, and that file stays.
fn documents_create_body(
    objects: &crate::auth::PrincipalRootObjectMutation<'_>,
    principal_id: &str,
    name: &str,
    body: &str,
) -> anyhow::Result<()> {
    let data_dir = objects.data_dir();
    let created = objects.create(
        principal_id,
        &documents_principal_root_uri(data_dir, principal_id)?,
        &documents_working_copy_uri(data_dir, principal_id, name)?,
        &documents_body_path(data_dir, principal_id, name)?,
        body.as_bytes(),
    );
    let taken = |io: &std::io::Error| io.kind() == ErrorKind::AlreadyExists;
    if matches!(&created, Err(error) if error.downcast_ref().is_some_and(taken)) {
        bail!(
            say!("server.another_file_got_the_name_name_meanwhile"),
            name = name
        );
    }
    created
}

fn documents_view(metadata: &DocumentsMetadata, body: String) -> DocumentsDocumentView {
    DocumentsDocumentView {
        revision: documents_revision(metadata, &body),
        doc_did: metadata.doc_did.clone(),
        document_uri: documents_object_uri(&metadata.doc_did),
        title: metadata.title.clone(),
        file_name: metadata.file_name.clone(),
        working_copy_uri: metadata.working_copy_uri.clone(),
        body,
        created_at: metadata.created_at,
        updated_at: metadata.updated_at,
        latest_published_cid: metadata.latest_published_cid.clone(),
        publish_history: metadata.publish_history.clone(),
    }
}

fn documents_revision(metadata: &DocumentsMetadata, body: &str) -> String {
    let canonical = serde_json::to_vec(&(
        &metadata.principal_id,
        &metadata.doc_did,
        &metadata.working_copy_uri,
        &metadata.title,
        body,
    ))
    .expect("document revision contains only strings");
    hex::encode(Sha256::digest(canonical))
}

fn documents_list_item(metadata: &DocumentsMetadata) -> DocumentsListItem {
    DocumentsListItem {
        doc_did: metadata.doc_did.clone(),
        document_uri: documents_object_uri(&metadata.doc_did),
        title: metadata.title.clone(),
        file_name: metadata.file_name.clone(),
        working_copy_uri: metadata.working_copy_uri.clone(),
        updated_at: metadata.updated_at,
        latest_published_cid: metadata.latest_published_cid.clone(),
    }
}

fn documents_load_metadata_index(
    objects: &crate::auth::PrincipalRootObjectMutation<'_>,
    principal_id: &str,
) -> anyhow::Result<Vec<DocumentsMetadata>> {
    let data_dir = objects.data_dir();
    documents_validate_principal_id(principal_id)?;
    let docs_root = documents_root(data_dir, principal_id)?;
    let metadata_root = documents_metadata_root(data_dir)?;

    if !docs_root.is_dir() || !metadata_root.is_dir() {
        return Ok(Vec::new());
    }

    let mut documents = Vec::new();
    for entry in std::fs::read_dir(&metadata_root)? {
        let entry = entry?;
        if !entry.path().is_dir() {
            continue;
        }
        let path = entry.path().join("document.json");
        if !path.is_file() {
            continue;
        }
        let Ok(bytes) = std::fs::read(&path) else {
            continue;
        };
        let Ok(metadata) = serde_json::from_slice::<DocumentsMetadata>(&bytes) else {
            continue;
        };
        if metadata.schema != DOCUMENTS_SCHEMA {
            continue;
        }
        if metadata.principal_id != principal_id {
            continue;
        }
        if docs_root.join(&metadata.file_name).is_file() {
            documents.push(metadata);
        }
    }

    documents.sort_by(|left, right| {
        right
            .updated_at
            .cmp(&left.updated_at)
            .then_with(|| left.title.cmp(&right.title))
    });
    Ok(documents)
}

/// Whether the file at `uri`, or a file in the folder at `uri`, is one that the
/// summary lists as still published.
pub(crate) fn published_document_in(
    data_dir: &Path,
    principal_id: &str,
    uri: &str,
) -> anyhow::Result<bool> {
    let objects = crate::auth::PrincipalRootObjectMutation::acquire(data_dir)?;
    let documents = documents_load_metadata_index(&objects, principal_id)?;
    Ok(documents.iter().any(|document| {
        document.latest_published_cid.is_some()
            && format!("{}/", document.working_copy_uri).starts_with(&format!("{uri}/"))
    }))
}

fn documents_load_summary(data_dir: &Path, principal_id: &str) -> anyhow::Result<DocumentsSummary> {
    let metadata = {
        let objects = crate::auth::PrincipalRootObjectMutation::acquire(data_dir)?;
        documents_load_metadata_index(&objects, principal_id)?
    };
    // The folder scan reads names and times only, so it runs without the
    // shared object lock; a file saved meanwhile shows on the next summary.
    let docs_root = documents_root(data_dir, principal_id)?;
    let mut scan = DocumentsFolderScan {
        indexed: metadata
            .iter()
            .map(|metadata| metadata.file_name.as_str())
            .collect(),
        base_uri: documents_working_copy_uri(data_dir, principal_id, "")?,
        visited: 0,
        files: Vec::new(),
    };
    // Only the principal's real Documents folder: nothing on the way to it,
    // nor the folder itself, may be a link.
    let real_folder = crate::auth::ensure_no_symlink_components(data_dir, &docs_root).is_ok()
        && std::fs::symlink_metadata(&docs_root).is_ok_and(|metadata| metadata.is_dir());
    if real_folder {
        scan.collect(&docs_root, "", 0);
    }
    let mut files = scan.files;
    files.sort_by(|left, right| {
        right
            .updated_at
            .cmp(&left.updated_at)
            .then_with(|| left.path.cmp(&right.path))
    });
    Ok(DocumentsSummary {
        documents: metadata.iter().map(documents_list_item).collect(),
        files,
    })
}

/// Walks the Documents folder by name to the start walk's folder depth,
/// skipping hidden entries, links and anything unreadable. It reads at most
/// `DOCUMENTS_FOLDER_ENTRIES_LIMIT` entries of any kind and keeps at most
/// `DOCUMENTS_FOLDER_FILES_LIMIT` files.
struct DocumentsFolderScan<'a> {
    indexed: std::collections::HashSet<&'a str>,
    base_uri: String,
    visited: usize,
    files: Vec<DocumentsFolderFile>,
}

impl DocumentsFolderScan<'_> {
    fn done(&self) -> bool {
        self.visited >= DOCUMENTS_FOLDER_ENTRIES_LIMIT
            || self.files.len() >= DOCUMENTS_FOLDER_FILES_LIMIT
    }

    fn collect(&mut self, dir: &Path, relative: &str, depth: usize) {
        if depth >= crate::auth::MAX_PRINCIPAL_ROOT_INVENTORY_DEPTH {
            return;
        }
        let Ok(entries) = std::fs::read_dir(dir) else {
            return;
        };
        for entry in entries {
            if self.done() {
                return;
            }
            self.visited += 1;
            let Ok(entry) = entry else {
                continue;
            };
            let Ok(name) = entry.file_name().into_string() else {
                continue;
            };
            // `DirEntry::file_type` does not follow a link.
            let Ok(file_type) = entry.file_type() else {
                continue;
            };
            if name.starts_with('.') || file_type.is_symlink() {
                continue;
            }
            let path = if relative.is_empty() {
                name.clone()
            } else {
                format!("{relative}/{name}")
            };
            if file_type.is_dir() {
                self.collect(&entry.path(), &path, depth + 1);
                continue;
            }
            let lower = name.to_ascii_lowercase();
            if !file_type.is_file()
                || !(lower.ends_with(".md") || lower.ends_with(".txt"))
                || self.indexed.contains(path.as_str())
            {
                continue;
            }
            let updated_at = entry
                .metadata()
                .ok()
                .and_then(|metadata| metadata.modified().ok())
                .and_then(|modified| modified.duration_since(UNIX_EPOCH).ok())
                .map_or(0, |elapsed| elapsed.as_secs());
            self.files.push(DocumentsFolderFile {
                uri: format!("{}{path}", self.base_uri),
                name,
                path,
                updated_at,
            });
        }
    }
}

/// A selection checked by Gateway before signing. Its private fields keep the
/// transport signer on the checked path, for the same Home and principal.
#[derive(Debug)]
pub(crate) struct AuthorizedDocumentLaunch {
    data_dir: PathBuf,
    principal_id: String,
    /// The URI the person selected. The launch token carries this, because
    /// the runtime authorizes it again. A managed name is not a readable root.
    requested: String,
    /// The object the guest reads. For a managed document this is its working
    /// copy; a Library path is already that object.
    uri: String,
}

impl AuthorizedDocumentLaunch {
    fn same_home(&self, data_dir: &Path, principal_id: &str) -> anyhow::Result<()> {
        if self.data_dir != data_dir || self.principal_id != principal_id {
            bail!("document_launch_uri_unauthorized");
        }
        Ok(())
    }

    /// The URI a launch token may carry. The runtime authorizes this string.
    pub(crate) fn grant_uri(&self, data_dir: &Path, principal_id: &str) -> anyhow::Result<&str> {
        self.same_home(data_dir, principal_id)?;
        Ok(&self.requested)
    }

    /// The object the guest reads after the token is authorized.
    pub(crate) fn selection(&self, data_dir: &Path, principal_id: &str) -> anyhow::Result<&str> {
        self.same_home(data_dir, principal_id)?;
        Ok(&self.uri)
    }
}

/// Check managed metadata or the owner's Library viewer eligibility, then
/// inspect the file binding and envelope header. The body stays with the viewer.
pub(crate) fn authorize_launch_uri(
    data_dir: &Path,
    principal_id: &str,
    uri: &str,
) -> anyhow::Result<AuthorizedDocumentLaunch> {
    if uri.len() > DOCUMENT_URI_MAX_BYTES {
        bail!("document_launch_uri_too_long");
    }
    let checked = || -> anyhow::Result<String> {
        if uri.contains('*') || uri.bytes().any(|byte| byte.is_ascii_control()) {
            bail!("invalid document URI character");
        }
        if uri.split('/').any(|part| part == "." || part == "..") {
            bail!("invalid document path");
        }
        let require_viewer_extension;
        let object_uri = if let Some(doc_did) = uri.strip_prefix("localhost://ElastOS/Documents/") {
            let objects = crate::auth::PrincipalRootObjectMutation::acquire(data_dir)?;
            let metadata = documents_load_metadata_for_principal(&objects, principal_id, doc_did)?;
            if metadata.doc_did != doc_did
                || metadata.working_copy_uri
                    != documents_working_copy_uri(
                        data_dir,
                        principal_id,
                        &documents_validate_import_file_name(&metadata.file_name)?,
                    )?
            {
                bail!("invalid document metadata binding");
            }
            require_viewer_extension = false;
            metadata.working_copy_uri
        } else {
            require_viewer_extension = true;
            uri.to_string()
        };
        crate::library::authorize_document_launch_object(
            data_dir,
            principal_id,
            &object_uri,
            require_viewer_extension,
        )?;
        Ok(object_uri)
    };
    let readable = checked().map_err(|_| anyhow!("document_launch_uri_unauthorized"))?;
    Ok(AuthorizedDocumentLaunch {
        data_dir: data_dir.to_path_buf(),
        principal_id: principal_id.to_string(),
        requested: uri.to_string(),
        uri: readable,
    })
}

pub fn documents_load_document(
    data_dir: &Path,
    principal_id: &str,
    doc_did: &str,
) -> anyhow::Result<DocumentsDocumentView> {
    let objects = crate::auth::PrincipalRootObjectMutation::acquire(data_dir)?;
    let metadata = documents_load_metadata_for_principal(&objects, principal_id, doc_did)?;
    let body = documents_load_body(&objects, principal_id, &metadata)?;
    Ok(documents_view(&metadata, body))
}

fn documents_create_local(
    data_dir: &Path,
    principal_id: &str,
    requested_title: Option<&str>,
) -> anyhow::Result<DocumentsDocumentView> {
    let objects = crate::auth::PrincipalRootObjectMutation::acquire(data_dir)?;
    documents_validate_principal_id(principal_id)?;
    let docs_root = documents_root(data_dir, principal_id)?;
    std::fs::create_dir_all(&docs_root)?;
    let owner_did = elastos_identity::runtime_did(data_dir)?;
    let title = documents_normalize_title(requested_title, DOCUMENTS_DEFAULT_TITLE);
    let file_name = documents_reserve_file_name(&docs_root, &documents_slugify_file_name(&title))?;
    let body = String::new();
    documents_create_body(&objects, principal_id, &file_name, &body)?;
    let ts = now_ts();
    let metadata = DocumentsMetadata {
        schema: DOCUMENTS_SCHEMA.to_string(),
        doc_did: documents_generate_did(),
        principal_id: principal_id.to_string(),
        owner_did,
        title,
        file_name: file_name.clone(),
        working_copy_uri: documents_working_copy_uri(data_dir, principal_id, &file_name)?,
        created_at: ts,
        updated_at: ts,
        latest_published_cid: None,
        publish_history: Vec::new(),
        source: None,
    };
    documents_save_metadata(&objects, &metadata)?;
    Ok(documents_view(&metadata, body))
}

pub fn documents_save_local(
    data_dir: &Path,
    principal_id: &str,
    doc_did: &str,
    request: DocumentsSaveRequest,
) -> anyhow::Result<DocumentsDocumentView> {
    let objects = crate::auth::PrincipalRootObjectMutation::acquire(data_dir)?;
    documents_save_locked(
        &objects,
        principal_id,
        doc_did,
        request,
        documents_save_metadata,
    )
}

fn documents_save_locked(
    objects: &crate::auth::PrincipalRootObjectMutation<'_>,
    principal_id: &str,
    doc_did: &str,
    request: DocumentsSaveRequest,
    save_metadata: impl FnOnce(
        &crate::auth::PrincipalRootObjectMutation<'_>,
        &DocumentsMetadata,
    ) -> anyhow::Result<()>,
) -> anyhow::Result<DocumentsDocumentView> {
    if request.if_revision.len() != 64
        || !request
            .if_revision
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
    {
        bail!("invalid document save revision");
    }
    let mut metadata = documents_load_metadata_for_principal(objects, principal_id, doc_did)?;
    let previous_body = documents_load_body(objects, principal_id, &metadata)?;
    if documents_revision(&metadata, &previous_body) != request.if_revision {
        bail!(DOCUMENT_CHANGED);
    }
    let title = documents_normalize_title(Some(&request.title), DOCUMENTS_DEFAULT_TITLE);
    let name = &metadata.file_name;
    documents_write_body(objects, principal_id, name, &previous_body, &request.body)?;
    metadata.title = title;
    metadata.updated_at = now_ts();
    // Existing format has two files: a metadata failure can follow a completed body write.
    save_metadata(objects, &metadata)
        .map_err(|_| anyhow!(say!("server.save_outcome_is_incomplete_read_the_current")))?;
    Ok(documents_view(&metadata, request.body))
}

pub fn documents_save_as_local(
    data_dir: &Path,
    principal_id: &str,
    doc_did: &str,
    requested_title: Option<&str>,
    requested_file_name: Option<&str>,
    body: &str,
) -> anyhow::Result<DocumentsDocumentView> {
    let objects = crate::auth::PrincipalRootObjectMutation::acquire(data_dir)?;
    let source = documents_load_metadata_for_principal(&objects, principal_id, doc_did)?;
    let docs_root = documents_root(data_dir, principal_id)?;
    let owner_did = elastos_identity::runtime_did(data_dir)?;
    let title = documents_normalize_title(requested_title, &source.title);
    let desired_name = match requested_file_name {
        Some(name) if !name.trim().is_empty() => name.trim().to_string(),
        _ => documents_slugify_file_name(&title),
    };
    let file_name = documents_reserve_file_name(&docs_root, &desired_name)?;
    documents_create_body(&objects, principal_id, &file_name, body)?;
    let ts = now_ts();
    let metadata = DocumentsMetadata {
        schema: DOCUMENTS_SCHEMA.to_string(),
        doc_did: documents_generate_did(),
        principal_id: principal_id.to_string(),
        owner_did,
        title,
        file_name: file_name.clone(),
        working_copy_uri: documents_working_copy_uri(data_dir, principal_id, &file_name)?,
        created_at: ts,
        updated_at: ts,
        latest_published_cid: None,
        publish_history: Vec::new(),
        source: None,
    };
    documents_save_metadata(&objects, &metadata)?;
    Ok(documents_view(&metadata, body.to_string()))
}

pub fn documents_import_chat_attachment_local(
    data_dir: &Path,
    principal_id: &str,
    request: DocumentsImportChatAttachmentRequest,
) -> anyhow::Result<DocumentsDocumentView> {
    let objects = crate::auth::PrincipalRootObjectMutation::acquire(data_dir)?;
    documents_validate_principal_id(principal_id)?;
    let attachment_id = request.attachment_id.trim();
    if attachment_id.is_empty()
        || attachment_id.contains('/')
        || attachment_id.contains('\\')
        || attachment_id
            .chars()
            .any(|ch| ch.is_ascii_control() || ch.is_ascii_whitespace())
    {
        bail!("invalid chat attachment id");
    }
    if let Some(existing) =
        documents_find_chat_attachment_import(&objects, principal_id, attachment_id)?
    {
        let body = documents_load_body(&objects, principal_id, &existing)?;
        return Ok(documents_view(&existing, body));
    }

    let docs_root = documents_root(data_dir, principal_id)?;
    std::fs::create_dir_all(&docs_root)?;
    let owner_did = elastos_identity::runtime_did(data_dir)?;
    let title = documents_normalize_title(Some(&request.file_name), say!("server.chat_attachment"));
    let desired_name = documents_validate_import_file_name(&request.file_name)
        .unwrap_or_else(|_| documents_slugify_file_name(&title));
    let file_name = documents_reserve_import_file_name(&docs_root, &desired_name)?;
    documents_create_body(&objects, principal_id, &file_name, &request.body)?;
    let ts = now_ts();
    let metadata = DocumentsMetadata {
        schema: DOCUMENTS_SCHEMA.to_string(),
        doc_did: documents_generate_did(),
        principal_id: principal_id.to_string(),
        owner_did,
        title,
        file_name: file_name.clone(),
        working_copy_uri: documents_working_copy_uri(data_dir, principal_id, &file_name)?,
        created_at: ts,
        updated_at: ts,
        latest_published_cid: None,
        publish_history: Vec::new(),
        source: Some(DocumentsSource {
            app: "chat-room".to_string(),
            kind: "attachment".to_string(),
            id: attachment_id.to_string(),
            mime: request
                .mime
                .map(|value| value.trim().to_string())
                .filter(|value| !value.is_empty()),
        }),
    };
    documents_save_metadata(&objects, &metadata)?;
    Ok(documents_view(&metadata, request.body))
}

fn documents_find_chat_attachment_import(
    objects: &crate::auth::PrincipalRootObjectMutation<'_>,
    principal_id: &str,
    attachment_id: &str,
) -> anyhow::Result<Option<DocumentsMetadata>> {
    Ok(documents_load_metadata_index(objects, principal_id)?
        .into_iter()
        .find(|metadata| {
            metadata.source.as_ref().is_some_and(|source| {
                source.app == "chat-room"
                    && source.kind == "attachment"
                    && source.id == attachment_id
            })
        }))
}

pub fn documents_delete_local(
    data_dir: &Path,
    principal_id: &str,
    doc_did: &str,
) -> anyhow::Result<()> {
    let objects = crate::auth::PrincipalRootObjectMutation::acquire(data_dir)?;
    let metadata = documents_load_metadata_for_principal(&objects, principal_id, doc_did)?;
    remove_file_if_exists(documents_root(data_dir, principal_id)?.join(&metadata.file_name))?;
    let metadata_dir = documents_metadata_root(data_dir)?.join(&metadata.doc_did);
    match std::fs::remove_dir_all(&metadata_dir) {
        Ok(()) => Ok(()),
        Err(err) if err.kind() == ErrorKind::NotFound => Ok(()),
        Err(err) => Err(err.into()),
    }
}

fn documents_export_publish(
    data_dir: &Path,
    principal_id: &str,
    doc_did: &str,
) -> anyhow::Result<DocumentsPublishExport> {
    let objects = crate::auth::PrincipalRootObjectMutation::acquire(data_dir)?;
    let metadata = documents_load_metadata_for_principal(&objects, principal_id, doc_did)?;
    let body = documents_load_body(&objects, principal_id, &metadata)?;
    let latest_record = documents_latest_publish_record(&metadata);
    let latest_published_content_digest = latest_record.map(|record| record.content_digest.clone());
    let latest_published_at = latest_record.map(|record| record.published_at);
    Ok(DocumentsPublishExport {
        doc_did: metadata.doc_did,
        title: metadata.title,
        file_name: metadata.file_name,
        owner_did: metadata.owner_did,
        body,
        next_version: metadata.publish_history.len() as u64 + 1,
        latest_published_cid: metadata.latest_published_cid,
        latest_published_content_digest,
        latest_published_at,
    })
}

fn documents_latest_publish_record(
    metadata: &DocumentsMetadata,
) -> Option<&DocumentsPublishRecord> {
    let latest_cid = metadata.latest_published_cid.as_deref()?;
    metadata
        .publish_history
        .iter()
        .rev()
        .find(|record| record.cid == latest_cid)
}

fn documents_finish_publish(
    data_dir: &Path,
    principal_id: &str,
    doc_did: &str,
    cid: &str,
    published_at: u64,
    content_digest: &str,
) -> anyhow::Result<()> {
    let objects = crate::auth::PrincipalRootObjectMutation::acquire(data_dir)?;
    let mut metadata = documents_load_metadata_for_principal(&objects, principal_id, doc_did)?;
    metadata.latest_published_cid = Some(cid.to_string());
    metadata.publish_history.push(DocumentsPublishRecord {
        cid: cid.to_string(),
        published_at,
        content_digest: content_digest.to_string(),
    });
    metadata.updated_at = now_ts();
    documents_save_metadata(&objects, &metadata)
}

fn documents_unpublish_local(
    data_dir: &Path,
    principal_id: &str,
    doc_did: &str,
) -> anyhow::Result<DocumentsDocumentView> {
    let objects = crate::auth::PrincipalRootObjectMutation::acquire(data_dir)?;
    let mut metadata = documents_load_metadata_for_principal(&objects, principal_id, doc_did)?;
    if metadata.latest_published_cid.is_none() {
        bail!("document is not published");
    }
    metadata.latest_published_cid = None;
    metadata.updated_at = now_ts();
    documents_save_metadata(&objects, &metadata)?;
    let body = documents_load_body(&objects, principal_id, &metadata)?;
    Ok(documents_view(&metadata, body))
}

fn remove_file_if_exists(path: PathBuf) -> anyhow::Result<()> {
    match std::fs::remove_file(path) {
        Ok(()) => Ok(()),
        Err(err) if err.kind() == ErrorKind::NotFound => Ok(()),
        Err(err) => Err(err.into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A5-S3c-0b: Documents resolves the Agent root from the stored record.
    #[cfg(unix)]
    #[test]
    fn a_stored_agents_documents_root_is_under_its_usersai_root() {
        use crate::auth::r4_fixture::{AGENT_ID, AGENT_ROOT};
        let data_dir = r6_document_home(crate::auth::PrincipalKind::Agent);
        let rooted = format!(
            "{}/Documents",
            AGENT_ROOT.strip_prefix("localhost://").unwrap()
        );
        let want = rooted_localhost_fs_path(data_dir.path(), &rooted).unwrap();
        assert_eq!(documents_root(data_dir.path(), AGENT_ID).unwrap(), want);
    }

    fn r6_document_home(kind: crate::auth::PrincipalKind) -> tempfile::TempDir {
        use crate::auth::r4_fixture::{store, AGENT_ROOT, HUMAN_ROOT};
        let dir = tempfile::tempdir().unwrap();
        store(dir.path(), kind);
        let root = if kind == crate::auth::PrincipalKind::Agent {
            AGENT_ROOT
        } else {
            HUMAN_ROOT
        };
        crate::auth::store_test_principal_root_protection_for(
            dir.path(),
            crate::auth::r4_fixture::principal_id(kind),
            root,
        );
        dir
    }

    #[cfg(unix)]
    #[test]
    fn r6_documents_root_uses_stored_kind() {
        use crate::auth::r4_fixture::{AGENT_ROOT, HUMAN_ROOT, ID};
        for (kind, root) in [
            (crate::auth::PrincipalKind::Agent, AGENT_ROOT),
            (crate::auth::PrincipalKind::Human, HUMAN_ROOT),
        ] {
            let dir = r6_document_home(kind);
            let result =
                documents_root(dir.path(), crate::auth::r4_fixture::principal_id(kind)).unwrap();
            assert_eq!(
                result,
                rooted_localhost_fs_path(
                    dir.path(),
                    &format!("{}/Documents", root.strip_prefix("localhost://").unwrap())
                )
                .unwrap()
            );
        }
        let missing = tempfile::tempdir().unwrap();
        assert!(documents_root(missing.path(), ID)
            .unwrap_err()
            .to_string()
            .contains("has no stored record"));
    }

    #[cfg(unix)]
    #[test]
    fn r6_documents_write_body_uses_stored_kind() {
        use crate::auth::r4_fixture::{AGENT_ROOT, HUMAN_ROOT, ID};
        for (kind, root) in [
            (crate::auth::PrincipalKind::Agent, AGENT_ROOT),
            (crate::auth::PrincipalKind::Human, HUMAN_ROOT),
        ] {
            let dir = r6_document_home(kind);
            let result = documents_create_local(
                dir.path(),
                crate::auth::r4_fixture::principal_id(kind),
                Some("R6"),
            );
            assert!(result.is_ok(), "stored {kind:?} body write: {result:?}");
            assert_eq!(
                result.unwrap().working_copy_uri,
                format!("{root}/Documents/r6.md")
            );
        }
        let missing = tempfile::tempdir().unwrap();
        assert!(documents_create_local(missing.path(), ID, Some("R6"))
            .unwrap_err()
            .to_string()
            .contains("has no stored record"));
    }

    #[cfg(unix)]
    #[test]
    fn r6_documents_load_body_uses_stored_kind() {
        use crate::auth::r4_fixture::{AGENT_ROOT, HUMAN_ROOT, ID};
        for (kind, root) in [
            (crate::auth::PrincipalKind::Agent, AGENT_ROOT),
            (crate::auth::PrincipalKind::Human, HUMAN_ROOT),
        ] {
            let dir = r6_document_home(kind);
            let created = documents_create_local(
                dir.path(),
                crate::auth::r4_fixture::principal_id(kind),
                Some("R6"),
            )
            .unwrap();
            let result = documents_load_document(
                dir.path(),
                crate::auth::r4_fixture::principal_id(kind),
                &created.doc_did,
            );
            assert!(result.is_ok(), "stored {kind:?} body read: {result:?}");
            assert_eq!(
                result.unwrap().working_copy_uri,
                format!("{root}/Documents/r6.md")
            );
        }
        let missing = r6_document_home(crate::auth::PrincipalKind::Human);
        let created = documents_create_local(missing.path(), ID, Some("R6")).unwrap();
        crate::auth::r4_fixture::remove(missing.path(), ID);
        let result = documents_load_document(missing.path(), ID, &created.doc_did);
        assert!(result
            .unwrap_err()
            .to_string()
            .contains("has no stored record"));
    }

    const TEST_CID: &str = "bafybeigdyrzt5sfp7udm7hu76uh7y26nf3efuylqabf3oclgtqy55fbzdi";
    const TEST_PRINCIPAL: &str = "person:local:test-documents";
    const OTHER_PRINCIPAL: &str = "person:local:other-documents";

    fn test_home() -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        for principal in [TEST_PRINCIPAL, OTHER_PRINCIPAL] {
            crate::auth::store_test_human_principal(dir.path(), principal);
        }
        dir
    }

    fn save_request(
        document: &DocumentsDocumentView,
        title: &str,
        body: &str,
    ) -> DocumentsSaveRequest {
        DocumentsSaveRequest {
            title: title.to_string(),
            body: body.to_string(),
            if_revision: document.revision.clone(),
        }
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn documents_save_requires_revision_before_any_write() {
        let dir = test_home();
        let document =
            documents_create_local(dir.path(), TEST_PRINCIPAL, Some("Original")).unwrap();
        let registry = Arc::new(ProviderRegistry::new());
        let provider = DocumentsProvider::new(dir.path().to_path_buf(), Arc::downgrade(&registry));
        let response = provider
            .send_raw(&json!({
                "op": "save", "principal_id": TEST_PRINCIPAL,
                "doc_did": document.doc_did, "title": "Changed", "body": "Changed",
            }))
            .await
            .unwrap();
        assert_eq!(response["status"], "error");
        for revision in ["", "abc", &"A".repeat(64)] {
            let mut request = save_request(&document, "Changed", "Changed");
            request.if_revision = revision.to_string();
            assert_eq!(
                documents_save_local(dir.path(), TEST_PRINCIPAL, &document.doc_did, request)
                    .unwrap_err()
                    .to_string(),
                "invalid document save revision"
            );
        }
        let loaded =
            documents_load_document(dir.path(), TEST_PRINCIPAL, &document.doc_did).unwrap();
        assert_eq!(loaded.revision, document.revision);
        assert_eq!(loaded.title, document.title);
        assert_eq!(loaded.body, document.body);
    }

    #[cfg(unix)]
    #[test]
    fn document_launch_metadata_and_library_binding_refuse_links() {
        let dir = test_home();
        let document = documents_create_local(dir.path(), TEST_PRINCIPAL, Some("Launch")).unwrap();
        let opens = crate::auth::principal_root_object_opens(dir.path());
        for uri in [&document.document_uri, &document.working_copy_uri] {
            let approved = authorize_launch_uri(dir.path(), TEST_PRINCIPAL, uri).unwrap();
            let readable = if uri.as_str() == document.document_uri {
                document.working_copy_uri.as_str()
            } else {
                uri.as_str()
            };
            assert_eq!(
                approved.selection(dir.path(), TEST_PRINCIPAL).unwrap(),
                readable
            );
            let (root, _) = elastos_common::localhost::parse_localhost_uri(readable).unwrap();
            assert!(
                elastos_common::localhost::v2_read_offers(root),
                "{readable}"
            );
            assert!(approved.selection(dir.path(), OTHER_PRINCIPAL).is_err());
            assert!(approved
                .selection(&dir.path().join("other-home"), TEST_PRINCIPAL)
                .is_err());
            assert_eq!(
                authorize_launch_uri(dir.path(), "person:local:foreign", uri)
                    .unwrap_err()
                    .to_string(),
                "document_launch_uri_unauthorized"
            );
        }
        assert_eq!(crate::auth::principal_root_object_opens(dir.path()), opens);
        assert_eq!(
            authorize_launch_uri(
                dir.path(),
                TEST_PRINCIPAL,
                &"x".repeat(DOCUMENT_URI_MAX_BYTES + 1)
            )
            .unwrap_err()
            .to_string(),
            "document_launch_uri_too_long"
        );
        let path = documents_body_path(dir.path(), TEST_PRINCIPAL, &document.file_name).unwrap();
        let held = path.with_extension("held");
        std::fs::rename(&path, &held).unwrap();
        std::os::unix::fs::symlink(&held, &path).unwrap();
        for uri in [&document.document_uri, &document.working_copy_uri] {
            assert_eq!(
                authorize_launch_uri(dir.path(), TEST_PRINCIPAL, uri)
                    .unwrap_err()
                    .to_string(),
                "document_launch_uri_unauthorized"
            );
        }
    }

    #[cfg(unix)]
    #[test]
    fn document_launch_library_roots_ignore_summary_limits_and_accept_legacy_plaintext() {
        let dir = test_home();
        let protection =
            crate::auth::store_test_principal_root_protection(dir.path(), TEST_PRINCIPAL);
        let root = protection.localhost_root;
        for folder in [
            "",
            "Downloads/",
            "Desktop/",
            "Public/",
            "WebSpaces/",
            "Documents/",
        ] {
            let uri = format!("{root}/{folder}note.md");
            let path =
                rooted_localhost_fs_path(dir.path(), uri.strip_prefix("localhost://").unwrap())
                    .unwrap();
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(&path, b"legacy plaintext").unwrap();
            authorize_launch_uri(dir.path(), TEST_PRINCIPAL, &uri).unwrap();
            assert_eq!(std::fs::read(&path).unwrap(), b"legacy plaintext");
            assert!(authorize_launch_uri(dir.path(), OTHER_PRINCIPAL, &uri).is_err());
        }
        let docs = documents_root(dir.path(), TEST_PRINCIPAL).unwrap();
        for n in 0..501 {
            std::fs::write(docs.join(format!("{n}.txt")), b"plain").unwrap();
        }
        for n in 0..501 {
            authorize_launch_uri(
                dir.path(),
                TEST_PRINCIPAL,
                &format!("{root}/Documents/{n}.txt"),
            )
            .unwrap();
        }
        // A sparse large plaintext file exercises the bounded head/tail probe.
        let path = docs.join("large.txt");
        std::fs::File::create(&path)
            .unwrap()
            .set_len(100 * 1024 * 1024)
            .unwrap();
        authorize_launch_uri(
            dir.path(),
            TEST_PRINCIPAL,
            &format!("{root}/Documents/large.txt"),
        )
        .unwrap();
        for relative in [
            "Downloads/missing.md",
            "Downloads/",
            "Downloads/image.png",
            "Documents/../Downloads/note.md",
        ] {
            assert!(authorize_launch_uri(
                dir.path(),
                TEST_PRINCIPAL,
                &format!("{root}/{relative}")
            )
            .is_err());
        }
        assert!(crate::auth::principal_root_object_opens(dir.path()).is_empty());
    }

    /// Library saves the same file just before the text of Documents gets its
    /// name. That save stays, and the person reads that the document changed.
    #[cfg(unix)]
    #[test]
    fn a_document_replaces_only_the_text_that_it_was_written_from() {
        let dir = test_home();
        let made = documents_create_local(dir.path(), TEST_PRINCIPAL, Some("Note")).unwrap();
        let save = |document: &DocumentsDocumentView, body: &str| {
            let request = save_request(document, "Note", body);
            documents_save_local(dir.path(), TEST_PRINCIPAL, &document.doc_did, request)
        };
        let first = save(&made, "text one").unwrap();
        let root = documents_principal_root_uri(dir.path(), TEST_PRINCIPAL).unwrap();
        let folder = rooted_localhost_fs_path(dir.path(), &format!("{root}/Documents")).unwrap();
        let file = folder.join(&made.file_name);
        crate::auth::before_the_next_object_commit(|path| {
            std::fs::write(path, b"text two").unwrap()
        });
        let refused = save(&first, "text 1.1").unwrap_err();
        assert_eq!(refused.to_string(), DOCUMENT_CHANGED);
        assert_eq!(std::fs::read(&file).unwrap(), b"text two");
        let now = documents_load_document(dir.path(), TEST_PRINCIPAL, &made.doc_did).unwrap();
        assert_eq!(now.body, "text two");
        save(&now, "text 2.1").unwrap();
        assert_eq!(std::fs::read(&file).unwrap(), b"text 2.1");
    }

    /// Library saves a file under the free name just before the new document gets
    /// it. That file stays, and the person is told.
    #[cfg(unix)]
    #[test]
    fn a_new_document_takes_no_name_that_a_file_got_meanwhile() {
        let dir = test_home();
        let source = documents_create_local(dir.path(), TEST_PRINCIPAL, Some("Source")).unwrap();
        let root = documents_principal_root_uri(dir.path(), TEST_PRINCIPAL).unwrap();
        let folder = rooted_localhost_fs_path(dir.path(), &format!("{root}/Documents")).unwrap();
        for (name, new) in [("note.md", 0), ("copy.md", 1), ("chat.txt", 2)] {
            let theirs = folder.join(name);
            crate::auth::before_the_next_object_commit(move |path| {
                std::fs::write(path, b"theirs").unwrap()
            });
            let refused = match new {
                0 => documents_create_local(dir.path(), TEST_PRINCIPAL, Some("Note")),
                1 => documents_save_as_local(
                    dir.path(),
                    TEST_PRINCIPAL,
                    &source.doc_did,
                    None,
                    Some("copy.md"),
                    "ours",
                ),
                _ => documents_import_chat_attachment_local(
                    dir.path(),
                    TEST_PRINCIPAL,
                    DocumentsImportChatAttachmentRequest {
                        attachment_id: "one".into(),
                        file_name: "chat.txt".into(),
                        body: "ours".into(),
                        mime: None,
                    },
                ),
            };
            assert_eq!(std::fs::read(&theirs).unwrap(), b"theirs", "{name}");
            assert_eq!(
                refused.unwrap_err().to_string(),
                format!(
                    "Another file got the name {name} meanwhile. Nothing was saved. Try again."
                )
            );
        }
        let listed = documents_load_summary(dir.path(), TEST_PRINCIPAL).unwrap();
        assert_eq!(listed.documents.len(), 1, "only the source is a document");
    }

    #[cfg(unix)]
    #[test]
    fn document_launch_unprotected_notes_with_envelope_words_open() {
        let dir = test_home();
        let root = documents_principal_root_uri(dir.path(), TEST_PRINCIPAL).unwrap();
        for (name, text) in [
            ("ciphertext.md", "A note about \"ciphertext\"."),
            ("data-key.txt", "A note about \"data_key_id\"."),
        ] {
            let uri = format!("{root}/Documents/{name}");
            let path =
                rooted_localhost_fs_path(dir.path(), uri.strip_prefix("localhost://").unwrap())
                    .unwrap();
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            crate::auth::write_principal_root_object(
                dir.path(),
                TEST_PRINCIPAL,
                &root,
                &uri,
                &path,
                text.as_bytes(),
            )
            .unwrap();
            authorize_launch_uri(dir.path(), TEST_PRINCIPAL, &uri).unwrap();
            assert_eq!(
                crate::auth::read_principal_root_object(
                    dir.path(),
                    TEST_PRINCIPAL,
                    &root,
                    &uri,
                    &path,
                )
                .unwrap(),
                text.as_bytes(),
            );
        }
    }

    #[cfg(unix)]
    #[test]
    fn document_launch_noncanonical_protected_envelope_opens() {
        let dir = test_home();
        let root = crate::auth::store_test_principal_root_protection(dir.path(), TEST_PRINCIPAL)
            .localhost_root;
        let uri = format!("{root}/Documents/note.md");
        let path = rooted_localhost_fs_path(dir.path(), uri.strip_prefix("localhost://").unwrap())
            .unwrap();
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        crate::auth::write_principal_root_object(
            dir.path(),
            TEST_PRINCIPAL,
            &root,
            &uri,
            &path,
            b"protected note",
        )
        .unwrap();
        let envelope: serde_json::Value =
            serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        std::fs::write(&path, serde_json::to_vec_pretty(&envelope).unwrap()).unwrap();
        authorize_launch_uri(dir.path(), TEST_PRINCIPAL, &uri).unwrap();
        assert_eq!(
            crate::auth::read_principal_root_object(
                dir.path(), TEST_PRINCIPAL, &root, &uri, &path,
            )
            .unwrap(),
            b"protected note",
        );
    }

    #[cfg(unix)]
    #[test]
    fn document_launch_imported_extensions_require_managed_metadata() {
        let dir = test_home();
        for file_name in ["config.json", "notes.markdown", "report.csv"] {
            let imported = documents_import_chat_attachment_local(
                dir.path(),
                TEST_PRINCIPAL,
                DocumentsImportChatAttachmentRequest {
                    attachment_id: file_name.into(),
                    file_name: file_name.into(),
                    mime: None,
                    body: "from chat".into(),
                },
            )
            .unwrap();
            let approved =
                authorize_launch_uri(dir.path(), TEST_PRINCIPAL, &imported.document_uri).unwrap();
            assert_eq!(
                approved.selection(dir.path(), TEST_PRINCIPAL).unwrap(),
                imported.working_copy_uri
            );
            assert_ne!(imported.working_copy_uri, imported.document_uri);
            let (root, _) =
                elastos_common::localhost::parse_localhost_uri(&imported.working_copy_uri).unwrap();
            assert!(elastos_common::localhost::v2_read_offers(root));
            assert!(
                authorize_launch_uri(dir.path(), TEST_PRINCIPAL, &imported.working_copy_uri)
                    .is_err()
            );
        }
    }

    #[cfg(unix)]
    #[test]
    fn document_launch_refuses_private_places_and_ascii_controls() {
        let dir = test_home();
        let root = crate::auth::store_test_principal_root_protection(dir.path(), TEST_PRINCIPAL)
            .localhost_root;
        let mut paths = vec![
            ".Trash/note.md".to_string(),
            ".AppData/note.md".to_string(),
            "Documents/.hidden/note.md".to_string(),
            "Documents/.hidden.md".to_string(),
        ];
        paths.extend(
            (1u8..=31)
                .chain(std::iter::once(127))
                .map(|byte| format!("Documents/note{}.md", char::from(byte))),
        );
        for relative in paths {
            let uri = format!("{root}/{relative}");
            let path =
                rooted_localhost_fs_path(dir.path(), uri.strip_prefix("localhost://").unwrap())
                    .unwrap();
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, b"private or control character").unwrap();
            assert!(
                authorize_launch_uri(dir.path(), TEST_PRINCIPAL, &uri).is_err(),
                "{uri:?}"
            );
        }
        assert!(authorize_launch_uri(
            dir.path(),
            TEST_PRINCIPAL,
            &format!("{root}/Documents/nul\0.md")
        )
        .is_err());
    }

    #[cfg(unix)]
    #[test]
    fn document_launch_refuses_mismatched_envelope_header() {
        let dir = test_home();
        crate::auth::store_test_principal_root_protection(dir.path(), TEST_PRINCIPAL);
        let document = documents_create_local(dir.path(), TEST_PRINCIPAL, Some("Bound")).unwrap();
        let source = documents_body_path(dir.path(), TEST_PRINCIPAL, &document.file_name).unwrap();
        let root = documents_principal_root_uri(dir.path(), TEST_PRINCIPAL).unwrap();
        let uri = format!("{root}/Documents/copied.md");
        std::fs::copy(
            source,
            documents_root(dir.path(), TEST_PRINCIPAL)
                .unwrap()
                .join("copied.md"),
        )
        .unwrap();
        assert!(authorize_launch_uri(dir.path(), TEST_PRINCIPAL, &uri).is_err());
    }

    #[cfg(unix)]
    #[test]
    fn document_launch_managed_metadata_binds_principal_document_and_working_copy() {
        let dir = test_home();
        let document =
            documents_create_local(dir.path(), TEST_PRINCIPAL, Some("Metadata")).unwrap();
        let path = documents_metadata_path(dir.path(), &document.doc_did).unwrap();
        let original: serde_json::Value =
            serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        for (field, value) in [
            ("principal_id", OTHER_PRINCIPAL),
            ("doc_did", "did:elastos:other"),
            (
                "working_copy_uri",
                "localhost://Users/foreign/Documents/metadata.md",
            ),
            ("file_name", "../metadata.md"),
        ] {
            let mut metadata = original.clone();
            metadata[field] = json!(value);
            std::fs::write(&path, serde_json::to_vec(&metadata).unwrap()).unwrap();
            assert!(
                authorize_launch_uri(dir.path(), TEST_PRINCIPAL, &document.document_uri).is_err(),
                "{field}"
            );
        }
        std::fs::write(path, serde_json::to_vec(&original).unwrap()).unwrap();
        authorize_launch_uri(dir.path(), TEST_PRINCIPAL, &document.document_uri).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn documents_save_revision_covers_title_and_body_changes() {
        let dir = test_home();
        let original =
            documents_create_local(dir.path(), TEST_PRINCIPAL, Some("Original")).unwrap();
        let title_only = documents_save_local(
            dir.path(),
            TEST_PRINCIPAL,
            &original.doc_did,
            save_request(&original, "New title", &original.body),
        )
        .unwrap();
        assert_ne!(title_only.revision, original.revision);
        assert_eq!(title_only.body, original.body);
        let body_only = documents_save_local(
            dir.path(),
            TEST_PRINCIPAL,
            &original.doc_did,
            save_request(&title_only, &title_only.title, "New body"),
        )
        .unwrap();
        assert_ne!(body_only.revision, title_only.revision);
        assert_eq!(body_only.title, title_only.title);
        for stale in [&original, &title_only] {
            let err = documents_save_local(
                dir.path(),
                TEST_PRINCIPAL,
                &original.doc_did,
                save_request(stale, "Stale title", "Stale body"),
            )
            .unwrap_err();
            assert!(err
                .to_string()
                .starts_with("Document changed since it was read."));
        }
        let loaded =
            documents_load_document(dir.path(), TEST_PRINCIPAL, &original.doc_did).unwrap();
        assert_eq!(
            (loaded.title, loaded.body, loaded.revision),
            (body_only.title, body_only.body, body_only.revision)
        );
    }

    #[cfg(unix)]
    #[test]
    fn documents_save_revision_binds_principal_document_and_path() {
        let dir = test_home();
        let document =
            documents_create_local(dir.path(), TEST_PRINCIPAL, Some("Original")).unwrap();
        let objects = crate::auth::PrincipalRootObjectMutation::acquire(dir.path()).unwrap();
        let metadata = documents_load_metadata(&objects, &document.doc_did).unwrap();
        for field in ["principal", "document", "path"] {
            let mut changed = metadata.clone();
            match field {
                "principal" => changed.principal_id = OTHER_PRINCIPAL.to_string(),
                "document" => changed.doc_did = documents_generate_did(),
                "path" => changed.working_copy_uri.push_str(".other"),
                _ => unreachable!(),
            }
            assert_ne!(
                documents_revision(&changed, &document.body),
                document.revision
            );
        }
    }

    #[cfg(unix)]
    #[test]
    fn documents_save_rejects_wrong_principal_without_changes() {
        let dir = test_home();
        let document = documents_create_local(dir.path(), TEST_PRINCIPAL, Some("Private")).unwrap();
        let err = documents_save_local(
            dir.path(),
            OTHER_PRINCIPAL,
            &document.doc_did,
            save_request(&document, "Other", "Other"),
        )
        .unwrap_err();
        assert_eq!(
            err.to_string(),
            "document does not belong to this principal"
        );
        let loaded =
            documents_load_document(dir.path(), TEST_PRINCIPAL, &document.doc_did).unwrap();
        assert_eq!(
            (loaded.title, loaded.body, loaded.revision),
            (document.title, document.body, document.revision)
        );
    }

    #[cfg(unix)]
    #[test]
    fn documents_save_concurrent_revision_has_one_complete_winner() {
        let dir = test_home();
        let document =
            documents_create_local(dir.path(), TEST_PRINCIPAL, Some("Original")).unwrap();
        let start = std::sync::Barrier::new(2);
        let results = std::thread::scope(|scope| {
            let handles: Vec<_> = [("First", "First body"), ("Second", "Second body")]
                .into_iter()
                .map(|(title, body)| {
                    let start = &start;
                    let document = &document;
                    let data_dir = dir.path();
                    scope.spawn(move || {
                        start.wait();
                        documents_save_local(
                            data_dir,
                            TEST_PRINCIPAL,
                            &document.doc_did,
                            save_request(document, title, body),
                        )
                    })
                })
                .collect();
            handles
                .into_iter()
                .map(|handle| handle.join().unwrap())
                .collect::<Vec<_>>()
        });
        assert_eq!(results.iter().filter(|result| result.is_ok()).count(), 1);
        let winner = results
            .iter()
            .find_map(|result| result.as_ref().ok())
            .unwrap();
        let loser = results
            .iter()
            .find_map(|result| result.as_ref().err())
            .unwrap();
        assert!(loser
            .to_string()
            .starts_with("Document changed since it was read."));
        let loaded =
            documents_load_document(dir.path(), TEST_PRINCIPAL, &document.doc_did).unwrap();
        assert_eq!(
            (&loaded.title, &loaded.body, &loaded.revision),
            (&winner.title, &winner.body, &winner.revision)
        );
    }

    #[cfg(unix)]
    #[test]
    fn documents_save_detects_other_principal_root_body_writer() {
        let dir = test_home();
        let document =
            documents_create_local(dir.path(), TEST_PRINCIPAL, Some("Original")).unwrap();
        crate::auth::write_principal_root_object(
            dir.path(),
            TEST_PRINCIPAL,
            &crate::auth::principal_localhost_root(TEST_PRINCIPAL),
            &document.working_copy_uri,
            &documents_body_path(dir.path(), TEST_PRINCIPAL, &document.file_name).unwrap(),
            b"Changed through the object path",
        )
        .unwrap();
        let err = documents_save_local(
            dir.path(),
            TEST_PRINCIPAL,
            &document.doc_did,
            save_request(&document, "Stale title", "Stale body"),
        )
        .unwrap_err();
        assert!(err
            .to_string()
            .starts_with("Document changed since it was read."));
        let loaded =
            documents_load_document(dir.path(), TEST_PRINCIPAL, &document.doc_did).unwrap();
        assert_eq!(loaded.title, document.title);
        assert_eq!(loaded.body, "Changed through the object path");
        assert_ne!(loaded.revision, document.revision);
    }

    #[cfg(unix)]
    #[test]
    fn a_document_waits_for_both_folders_before_the_save_succeeds() {
        use elastos_common::durable_file::stop_after;
        let dir = test_home();
        let doc = documents_create_local(dir.path(), TEST_PRINCIPAL, Some("First")).unwrap();
        let objects = crate::auth::PrincipalRootObjectMutation::acquire(dir.path()).unwrap();
        let mut metadata = documents_load_metadata(&objects, &doc.doc_did).unwrap();
        metadata.title = "Second".into();
        let save = || documents_save_metadata(&objects, &metadata);
        // Folder of the body, the folders that lead to the record, then
        // four steps of the atomic write.
        for step in 0..6 {
            assert!(stop_after(step, save).is_none(), "step {step}");
            let current = documents_load_metadata(&objects, &doc.doc_did).unwrap();
            assert_eq!(current.title, if step < 5 { "First" } else { "Second" });
        }
        save().unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn a_new_document_record_waits_for_its_own_folder_to_last() {
        use std::os::unix::fs::PermissionsExt;
        let dir = test_home();
        let doc = documents_create_local(dir.path(), TEST_PRINCIPAL, Some("First")).unwrap();
        let objects = crate::auth::PrincipalRootObjectMutation::acquire(dir.path()).unwrap();
        let mut metadata = documents_load_metadata(&objects, &doc.doc_did).unwrap();
        metadata.doc_did = documents_generate_did();
        let path = documents_metadata_path(dir.path(), &metadata.doc_did).unwrap();
        let records = documents_metadata_root(dir.path()).unwrap();
        let mode = |mode| std::fs::set_permissions(&records, PermissionsExt::from_mode(mode));
        // The folder above the new record folder cannot be brought to the disk.
        mode(0o300).unwrap();
        let saved = documents_save_metadata(&objects, &metadata);
        mode(0o700).unwrap();
        assert!(saved.is_err());
        assert!(!path.exists(), "the record came before its folder lasted");
        documents_save_metadata(&objects, &metadata).unwrap();
        assert!(path.is_file());
    }

    #[cfg(unix)]
    #[test]
    fn documents_save_metadata_failure_reports_partial_outcome_until_read() {
        let dir = test_home();
        let document =
            documents_create_local(dir.path(), TEST_PRINCIPAL, Some("Original")).unwrap();
        let metadata_path = documents_metadata_path(dir.path(), &document.doc_did).unwrap();
        let metadata_before = std::fs::read(&metadata_path).unwrap();
        let err = {
            let objects = crate::auth::PrincipalRootObjectMutation::acquire(dir.path()).unwrap();
            documents_save_locked(
                &objects,
                TEST_PRINCIPAL,
                &document.doc_did,
                save_request(&document, "New title", "New body"),
                |_, _| Err(anyhow!("injected metadata write failure")),
            )
            .unwrap_err()
        };
        assert_eq!(
            err.to_string(),
            "Save outcome is incomplete. Read the current document before retrying."
        );
        assert_eq!(std::fs::read(metadata_path).unwrap(), metadata_before);
        let retry = documents_save_local(
            dir.path(),
            TEST_PRINCIPAL,
            &document.doc_did,
            save_request(&document, "New title", "New body"),
        )
        .unwrap_err();
        assert!(retry
            .to_string()
            .starts_with("Document changed since it was read."));
        let observed =
            documents_load_document(dir.path(), TEST_PRINCIPAL, &document.doc_did).unwrap();
        assert_eq!(observed.title, "Original");
        assert_eq!(observed.body, "New body");
        assert_ne!(observed.revision, document.revision);
        let recovered = documents_save_local(
            dir.path(),
            TEST_PRINCIPAL,
            &document.doc_did,
            save_request(&observed, "Explicit recovered title", "Newer local edits"),
        )
        .unwrap();
        assert_eq!(recovered.title, "Explicit recovered title");
        assert_eq!(recovered.body, "Newer local edits");
    }

    struct MockIpfsProvider {
        cid: String,
        add_count: tokio::sync::Mutex<usize>,
        published_paths: tokio::sync::Mutex<Vec<String>>,
        published_files: tokio::sync::Mutex<std::collections::BTreeMap<String, Vec<u8>>>,
        unpinned: tokio::sync::Mutex<Vec<String>>,
    }

    impl MockIpfsProvider {
        fn new(cid: &str) -> Self {
            Self {
                cid: cid.to_string(),
                add_count: tokio::sync::Mutex::new(0),
                published_paths: tokio::sync::Mutex::new(Vec::new()),
                published_files: tokio::sync::Mutex::new(std::collections::BTreeMap::new()),
                unpinned: tokio::sync::Mutex::new(Vec::new()),
            }
        }
    }

    #[async_trait::async_trait]
    impl Provider for MockIpfsProvider {
        async fn handle(
            &self,
            _request: ResourceRequest,
        ) -> Result<ResourceResponse, ProviderError> {
            Err(ProviderError::Provider(
                "mock ipfs provider only supports raw operations".into(),
            ))
        }

        fn schemes(&self) -> Vec<&'static str> {
            Vec::new()
        }

        fn name(&self) -> &'static str {
            "mock-ipfs-provider"
        }

        async fn send_raw(&self, request: &Value) -> Result<Value, ProviderError> {
            match request.get("op").and_then(|op| op.as_str()) {
                Some("add_directory") => {
                    *self.add_count.lock().await += 1;
                    *self.published_paths.lock().await = request["files"]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .filter_map(|file| file["path"].as_str().map(str::to_string))
                        .collect();
                    use base64::Engine as _;
                    *self.published_files.lock().await = request["files"]
                        .as_array()
                        .unwrap()
                        .iter()
                        .map(|file| {
                            (
                                file["path"].as_str().unwrap().to_string(),
                                base64::engine::general_purpose::STANDARD
                                    .decode(file["data"].as_str().unwrap())
                                    .unwrap(),
                            )
                        })
                        .collect();
                    Ok(json!({
                        "status": "ok",
                        "data": {
                            "cid": self.cid,
                        },
                    }))
                }
                Some("unpin") => {
                    let cid = request
                        .get("cid")
                        .and_then(|value| value.as_str())
                        .unwrap_or_default()
                        .to_string();
                    self.unpinned.lock().await.push(cid);
                    Ok(json!({
                        "status": "ok",
                        "data": {},
                    }))
                }
                _ => Ok(provider_error(
                    "unsupported",
                    "unsupported mock ipfs operation",
                )),
            }
        }
    }

    #[cfg(unix)]
    #[test]
    fn documents_summary_is_read_only_on_empty_store() {
        let dir = test_home();

        let summary = documents_load_summary(dir.path(), TEST_PRINCIPAL).unwrap();

        assert!(summary.documents.is_empty() && summary.files.is_empty());
        assert!(!documents_root(dir.path(), TEST_PRINCIPAL).unwrap().exists());
        assert!(!documents_metadata_root(dir.path()).unwrap().exists());
    }

    #[cfg(unix)]
    #[test]
    fn documents_summary_lists_plain_folder_files_without_importing() {
        let dir = test_home();
        let docs_root = documents_root(dir.path(), TEST_PRINCIPAL).unwrap();
        std::fs::create_dir_all(docs_root.join("Notes")).unwrap();
        std::fs::create_dir_all(docs_root.join(".hidden")).unwrap();
        std::fs::write(docs_root.join("Legacy.md"), "# Legacy\n").unwrap();
        std::fs::write(docs_root.join("New File.txt"), "plain\n").unwrap();
        std::fs::write(docs_root.join("Notes").join("Todo.TXT"), "todo\n").unwrap();
        std::fs::write(docs_root.join("photo.png"), [0u8; 4]).unwrap();
        std::fs::write(docs_root.join(".hidden").join("Secret.md"), "x\n").unwrap();

        let summary = documents_load_summary(dir.path(), TEST_PRINCIPAL).unwrap();

        assert!(summary.documents.is_empty());
        let mut paths = summary
            .files
            .iter()
            .map(|file| file.path.as_str())
            .collect::<Vec<_>>();
        paths.sort_unstable();
        assert_eq!(paths, ["Legacy.md", "New File.txt", "Notes/Todo.TXT"]);
        let root = crate::auth::principal_localhost_root(TEST_PRINCIPAL);
        let todo = summary
            .files
            .iter()
            .find(|file| file.path == "Notes/Todo.TXT")
            .unwrap();
        assert_eq!(todo.uri, format!("{root}/Documents/Notes/Todo.TXT"));
        assert_eq!(todo.name, "Todo.TXT");
        assert!(todo.updated_at > 0);
        assert!(!documents_metadata_root(dir.path()).unwrap().exists());
        assert!(docs_root.join("Legacy.md").is_file());
    }

    #[cfg(unix)]
    #[test]
    fn documents_summary_folder_files_stay_within_depth_and_count() {
        let dir = test_home();
        let docs_root = documents_root(dir.path(), TEST_PRINCIPAL).unwrap();
        let mut deep = docs_root.clone();
        for level in 0..crate::auth::MAX_PRINCIPAL_ROOT_INVENTORY_DEPTH {
            deep = deep.join(format!("d{level}"));
        }
        std::fs::create_dir_all(&deep).unwrap();
        std::fs::write(deep.join("Too deep.md"), "x\n").unwrap();
        std::fs::write(deep.parent().unwrap().join("Deepest.md"), "x\n").unwrap();

        let summary = documents_load_summary(dir.path(), TEST_PRINCIPAL).unwrap();
        let names = summary
            .files
            .iter()
            .map(|file| file.name.as_str())
            .collect::<Vec<_>>();
        assert_eq!(names, ["Deepest.md"]);

        for index in 0..=DOCUMENTS_FOLDER_FILES_LIMIT {
            std::fs::write(docs_root.join(format!("n{index:03}.txt")), "x\n").unwrap();
        }
        let summary = documents_load_summary(dir.path(), TEST_PRINCIPAL).unwrap();
        assert_eq!(summary.files.len(), DOCUMENTS_FOLDER_FILES_LIMIT);
    }

    #[cfg(unix)]
    #[test]
    fn documents_summary_folder_scan_reads_a_bounded_number_of_entries() {
        let dir = test_home();
        let docs_root = dir.path().join("Documents");
        std::fs::create_dir_all(docs_root.join("folder")).unwrap();
        // Folders and files Documents does not list count as well.
        for index in 0..DOCUMENTS_FOLDER_ENTRIES_LIMIT {
            std::fs::write(docs_root.join(format!("photo{index}.png")), "").unwrap();
            std::fs::write(docs_root.join("folder").join(format!("p{index}.png")), "").unwrap();
        }

        let mut scan = DocumentsFolderScan {
            indexed: Default::default(),
            base_uri: String::new(),
            visited: 0,
            files: Vec::new(),
        };
        scan.collect(&docs_root, "", 0);

        assert_eq!(scan.visited, DOCUMENTS_FOLDER_ENTRIES_LIMIT);
    }

    #[cfg(unix)]
    #[test]
    fn documents_summary_does_not_list_through_a_linked_documents_folder() {
        let outside = tempfile::tempdir().unwrap();
        std::fs::write(outside.path().join("Elsewhere.txt"), "x\n").unwrap();

        // The Documents folder itself is a link.
        let dir = test_home();
        let docs_root = documents_root(dir.path(), TEST_PRINCIPAL).unwrap();
        std::fs::create_dir_all(docs_root.parent().unwrap()).unwrap();
        std::os::unix::fs::symlink(outside.path(), &docs_root).unwrap();
        let summary = documents_load_summary(dir.path(), TEST_PRINCIPAL).unwrap();
        assert!(summary.files.is_empty(), "{:?}", summary.files);

        // A folder on the way to it is a link.
        let dir = test_home();
        let docs_root = documents_root(dir.path(), TEST_PRINCIPAL).unwrap();
        let principal_folder = docs_root.parent().unwrap();
        std::fs::create_dir_all(principal_folder.parent().unwrap()).unwrap();
        std::fs::create_dir_all(outside.path().join("Documents")).unwrap();
        std::fs::write(outside.path().join("Documents").join("Away.md"), "x\n").unwrap();
        std::os::unix::fs::symlink(outside.path(), principal_folder).unwrap();
        let summary = documents_load_summary(dir.path(), TEST_PRINCIPAL).unwrap();
        assert!(summary.files.is_empty(), "{:?}", summary.files);

        // A link inside it is skipped.
        let dir = test_home();
        let docs_root = documents_root(dir.path(), TEST_PRINCIPAL).unwrap();
        std::fs::create_dir_all(&docs_root).unwrap();
        std::fs::write(docs_root.join("Own.md"), "x\n").unwrap();
        std::os::unix::fs::symlink(outside.path(), docs_root.join("Linked")).unwrap();
        std::os::unix::fs::symlink(
            outside.path().join("Elsewhere.txt"),
            docs_root.join("Linked.txt"),
        )
        .unwrap();
        let summary = documents_load_summary(dir.path(), TEST_PRINCIPAL).unwrap();
        let paths = summary
            .files
            .iter()
            .map(|file| file.path.as_str())
            .collect::<Vec<_>>();
        assert_eq!(paths, ["Own.md"]);
    }

    #[cfg(unix)]
    #[test]
    fn documents_create_explicitly_adds_summary_object() {
        let dir = test_home();

        let document =
            documents_create_local(dir.path(), TEST_PRINCIPAL, Some("Project Plan")).unwrap();
        let summary = documents_load_summary(dir.path(), TEST_PRINCIPAL).unwrap();

        assert_eq!(summary.documents.len(), 1);
        assert_eq!(summary.documents[0].doc_did, document.doc_did);
        assert_eq!(
            summary.documents[0].document_uri,
            documents_object_uri(&document.doc_did)
        );
        assert_eq!(summary.documents[0].title, "Project Plan");
        assert!(
            summary.files.is_empty(),
            "a Documents object is listed once"
        );
    }

    #[cfg(unix)]
    #[test]
    fn documents_import_chat_attachment_is_idempotent_local_object() {
        let dir = test_home();

        let imported = documents_import_chat_attachment_local(
            dir.path(),
            TEST_PRINCIPAL,
            DocumentsImportChatAttachmentRequest {
                attachment_id: "attachment-123".to_string(),
                file_name: "Shared Note.txt".to_string(),
                mime: Some("text/plain".to_string()),
                body: "from chat".to_string(),
            },
        )
        .unwrap();

        assert_eq!(imported.title, "Shared Note.txt");
        assert_eq!(imported.body, "from chat");
        let root = crate::auth::principal_localhost_root(TEST_PRINCIPAL);
        assert_eq!(
            imported.working_copy_uri,
            format!("{root}/Documents/Shared Note.txt")
        );
        let summary = documents_load_summary(dir.path(), TEST_PRINCIPAL).unwrap();
        assert_eq!(summary.documents.len(), 1);
        assert_eq!(summary.documents[0].doc_did, imported.doc_did);
        assert!(
            summary.files.is_empty(),
            "a Documents object is listed once"
        );

        documents_save_local(
            dir.path(),
            TEST_PRINCIPAL,
            &imported.doc_did,
            save_request(&imported, "Shared Note", "edited locally"),
        )
        .unwrap();

        let reopened = documents_import_chat_attachment_local(
            dir.path(),
            TEST_PRINCIPAL,
            DocumentsImportChatAttachmentRequest {
                attachment_id: "attachment-123".to_string(),
                file_name: "Shared Note.txt".to_string(),
                mime: Some("text/plain".to_string()),
                body: "stale original bytes".to_string(),
            },
        )
        .unwrap();

        assert_eq!(reopened.doc_did, imported.doc_did);
        assert_eq!(reopened.body, "edited locally");
        let summary = documents_load_summary(dir.path(), TEST_PRINCIPAL).unwrap();
        assert_eq!(summary.documents.len(), 1);
    }

    #[cfg(unix)]
    #[test]
    fn documents_working_copy_is_encrypted_for_protected_principal_root() {
        let dir = test_home();
        let protection =
            crate::auth::store_test_principal_root_protection(dir.path(), TEST_PRINCIPAL);

        let document = documents_create_local(dir.path(), TEST_PRINCIPAL, Some("Secrets")).unwrap();
        let saved = documents_save_local(
            dir.path(),
            TEST_PRINCIPAL,
            &document.doc_did,
            save_request(&document, "Secrets", "# Secret\n"),
        )
        .unwrap();

        assert_eq!(saved.body, "# Secret\n");
        let body_path = documents_body_path(dir.path(), TEST_PRINCIPAL, &saved.file_name).unwrap();
        let stored = std::fs::read_to_string(&body_path).unwrap();
        assert!(!stored.contains("# Secret"));
        assert!(stored.contains("elastos.principal-root.object/v1"));
        assert!(stored.contains(&protection.localhost_root));
        let loaded =
            documents_load_document(dir.path(), TEST_PRINCIPAL, &document.doc_did).unwrap();
        assert_eq!(loaded.body, "# Secret\n");
    }

    #[cfg(unix)]
    #[test]
    fn documents_publish_export_and_finish_records_revision() {
        let dir = test_home();
        let document =
            documents_create_local(dir.path(), TEST_PRINCIPAL, Some("Publish Me")).unwrap();
        let document = documents_save_local(
            dir.path(),
            TEST_PRINCIPAL,
            &document.doc_did,
            save_request(&document, "Publish Me", "# Publish Me\n"),
        )
        .unwrap();

        let export =
            documents_export_publish(dir.path(), TEST_PRINCIPAL, &document.doc_did).unwrap();

        assert_eq!(export.doc_did, document.doc_did);
        assert_eq!(export.body, "# Publish Me\n");
        assert_eq!(export.next_version, 1);
        assert_eq!(export.latest_published_cid, None);

        let newer = documents_save_local(
            dir.path(),
            TEST_PRINCIPAL,
            &document.doc_did,
            save_request(
                &document,
                "New title during publication",
                "New body during publication",
            ),
        )
        .unwrap();

        documents_finish_publish(
            dir.path(),
            TEST_PRINCIPAL,
            &document.doc_did,
            "bafybeigdyrzt5sfp7udm7hu76uh7y26nf3efuylqabf3oclgtqy55fbzdi",
            42,
            "sha256:abc123",
        )
        .unwrap();

        let republish =
            documents_export_publish(dir.path(), TEST_PRINCIPAL, &document.doc_did).unwrap();
        let loaded =
            documents_load_document(dir.path(), TEST_PRINCIPAL, &document.doc_did).unwrap();
        let summary = documents_load_summary(dir.path(), TEST_PRINCIPAL)
            .unwrap()
            .documents;

        assert_eq!(republish.next_version, 2);
        assert_eq!(loaded.title, newer.title);
        assert_eq!(loaded.body, newer.body);
        assert_eq!(loaded.revision, newer.revision);
        assert_eq!(summary[0].title, newer.title);
        assert_eq!(
            republish.latest_published_cid.as_deref(),
            Some("bafybeigdyrzt5sfp7udm7hu76uh7y26nf3efuylqabf3oclgtqy55fbzdi")
        );
        assert_eq!(
            republish.latest_published_content_digest.as_deref(),
            Some("sha256:abc123")
        );
        assert_eq!(republish.latest_published_at, Some(42));
        assert_eq!(
            loaded.latest_published_cid.as_deref(),
            Some("bafybeigdyrzt5sfp7udm7hu76uh7y26nf3efuylqabf3oclgtqy55fbzdi")
        );
        assert_eq!(loaded.publish_history.len(), 1);
        assert_eq!(loaded.publish_history[0].published_at, 42);
        assert_eq!(loaded.publish_history[0].content_digest, "sha256:abc123");
        assert_eq!(
            summary[0].latest_published_cid.as_deref(),
            Some("bafybeigdyrzt5sfp7udm7hu76uh7y26nf3efuylqabf3oclgtqy55fbzdi")
        );

        let unpublished =
            documents_unpublish_local(dir.path(), TEST_PRINCIPAL, &document.doc_did).unwrap();
        let summary = documents_load_summary(dir.path(), TEST_PRINCIPAL)
            .unwrap()
            .documents;
        let republish =
            documents_export_publish(dir.path(), TEST_PRINCIPAL, &document.doc_did).unwrap();

        assert_eq!(unpublished.latest_published_cid, None);
        assert_eq!(unpublished.publish_history.len(), 1);
        assert_eq!(summary[0].latest_published_cid, None);
        assert_eq!(republish.latest_published_cid, None);
        assert_eq!(republish.latest_published_content_digest, None);
        assert_eq!(republish.latest_published_at, None);
        assert_eq!(republish.next_version, 2);
        assert!(documents_unpublish_local(dir.path(), TEST_PRINCIPAL, &document.doc_did).is_err());
    }

    #[cfg(unix)]
    #[test]
    fn documents_reject_cross_principal_document_access() {
        let dir = test_home();
        let owned =
            documents_create_local(dir.path(), TEST_PRINCIPAL, Some("Private Notes")).unwrap();

        let err = documents_load_document(dir.path(), OTHER_PRINCIPAL, &owned.doc_did).unwrap_err();
        assert_eq!(
            err.to_string(),
            "document does not belong to this principal"
        );
        assert!(documents_delete_local(dir.path(), OTHER_PRINCIPAL, &owned.doc_did).is_err());
        assert!(documents_load_summary(dir.path(), OTHER_PRINCIPAL)
            .unwrap()
            .documents
            .is_empty());
        assert_eq!(
            documents_load_summary(dir.path(), TEST_PRINCIPAL)
                .unwrap()
                .documents
                .len(),
            1
        );
    }

    #[cfg(unix)]
    #[test]
    fn documents_rejects_unsupported_metadata_schema() {
        let dir = test_home();
        let document =
            documents_create_local(dir.path(), TEST_PRINCIPAL, Some("Schema Test")).unwrap();
        let path = documents_metadata_path(dir.path(), &document.doc_did).unwrap();
        let mut metadata =
            serde_json::from_slice::<serde_json::Value>(&std::fs::read(&path).unwrap()).unwrap();
        metadata["schema"] = json!("elastos.document/v1");
        std::fs::write(&path, serde_json::to_vec_pretty(&metadata).unwrap()).unwrap();

        let err =
            documents_load_document(dir.path(), TEST_PRINCIPAL, &document.doc_did).unwrap_err();
        assert_eq!(err.to_string(), "unsupported document schema");
    }

    #[cfg(unix)]
    #[test]
    fn documents_summary_skips_incompatible_metadata_entries() {
        let dir = test_home();
        let document = documents_create_local(dir.path(), TEST_PRINCIPAL, Some("Current")).unwrap();
        let legacy_did = "did:key:z6Mklegacydoc";
        let legacy_dir = documents_metadata_root(dir.path())
            .unwrap()
            .join(legacy_did);
        std::fs::create_dir_all(&legacy_dir).unwrap();
        std::fs::write(
            legacy_dir.join("document.json"),
            serde_json::to_vec_pretty(&json!({
                "schema": "elastos.document/v1",
                "doc_did": legacy_did,
                "title": "Legacy",
                "file_name": "Legacy.md",
                "working_copy_uri": format!("{}{}{}", "localhost://Users", "/self", "/Documents/Legacy.md"),
                "created_at": 1,
                "updated_at": 1
            }))
            .unwrap(),
        )
        .unwrap();

        let summary = documents_load_summary(dir.path(), TEST_PRINCIPAL)
            .unwrap()
            .documents;

        assert_eq!(summary.len(), 1);
        assert_eq!(summary[0].doc_did, document.doc_did);
    }

    #[test]
    fn documents_publish_reuses_current_cid_for_same_content_digest() {
        let export = DocumentsPublishExport {
            doc_did: "did:key:z6Mkdoc".to_string(),
            title: "Notes".to_string(),
            file_name: "notes.md".to_string(),
            owner_did: "did:key:z6Mkowner".to_string(),
            body: "# Notes\n".to_string(),
            next_version: 2,
            latest_published_cid: Some(TEST_CID.to_string()),
            latest_published_content_digest: Some("sha256:same".to_string()),
            latest_published_at: Some(123),
        };

        let reused = documents_existing_publish_response(&export, "sha256:same").unwrap();

        assert_eq!(reused.cid, TEST_CID);
        assert_eq!(reused.uri, format!("elastos://{TEST_CID}"));
        assert_eq!(reused.route, format!("/s/{TEST_CID}/"));
        assert_eq!(reused.published_at, 123);
        assert!(documents_existing_publish_response(&export, "sha256:changed").is_none());
    }

    #[cfg(unix)]
    #[test]
    fn documents_rejects_doc_did_path_traversal() {
        let dir = test_home();
        for doc_did in [
            "../did:key:z6Mkdoc",
            "did:key:../z6Mkdoc",
            "did:key:z6Mkdoc/other",
            "did:key:z6Mkdoc\\other",
            "not-a-did",
            " did:key:z6Mkdoc",
        ] {
            let err = documents_metadata_path(dir.path(), doc_did).unwrap_err();
            assert_eq!(err.to_string(), "invalid document DID");
        }
        let valid = documents_metadata_path(dir.path(), "did:key:z6Mkdoc").unwrap();
        assert!(valid.ends_with("did:key:z6Mkdoc/document.json"));
    }

    #[test]
    fn documents_static_bundle_rejects_reserved_file_names() {
        let export = |file_name: &str| DocumentsPublishExport {
            doc_did: "did:key:z6Mkdoc".to_string(),
            title: "Notes".to_string(),
            file_name: file_name.to_string(),
            owner_did: "did:key:z6Mkowner".to_string(),
            body: "<script>alert(1)</script>\n".to_string(),
            next_version: 1,
            latest_published_cid: None,
            latest_published_content_digest: None,
            latest_published_at: None,
        };
        for name in [
            "index.html",
            "Index.html",
            "INDEX.HTML",
            "_share.json",
            "_Share.json",
            "_elastos_object.json",
            "_Elastos_Object.json",
        ] {
            let err = documents_static_bundle(&export(name)).unwrap_err();
            assert!(
                err.to_string()
                    .contains("reserved document bundle file name"),
                "{name}: {err}"
            );
        }
        let (bundle, _) = documents_static_bundle(&export("notes.md")).unwrap();
        let page = std::fs::read_to_string(bundle.path().join("index.html")).unwrap();
        assert!(page.contains("default-src 'none'"), "{page}");
        assert!(!page.contains("<script"), "{page}");
        let raw = std::fs::read_to_string(bundle.path().join("notes.md")).unwrap();
        assert!(raw.contains("<script>alert(1)</script>"), "{raw}");
    }

    #[test]
    fn documents_static_bundle_publishes_only_safe_raw_names() {
        for name in [
            "x.html",
            "x.HTML",
            "x.htm",
            "x.svg",
            "x.SVG",
            "x.js",
            "../x.md",
            "sub/x.md",
            "sub\\x.txt",
            "x..md",
            "",
            "x\0.md",
            "notes.md",
            "notes.MD",
            "notes.txt",
            "notes.TXT",
        ] {
            let export = DocumentsPublishExport {
                doc_did: "did:key:z6Mkdoc".into(),
                title: "Notes".into(),
                file_name: name.into(),
                owner_did: "did:key:z6Mkowner".into(),
                body: "<script>alert(1)</script>\n".into(),
                next_version: 1,
                latest_published_cid: None,
                latest_published_content_digest: None,
                latest_published_at: None,
            };
            let (bundle, meta) = documents_static_bundle(&export).unwrap();
            let raw_expected = ["notes.md", "notes.MD", "notes.txt", "notes.TXT"].contains(&name);
            let mut files = vec![(
                "index.html".to_string(),
                std::fs::read(bundle.path().join("index.html")).unwrap(),
            )];
            if raw_expected {
                let raw = std::fs::read(bundle.path().join(name)).unwrap();
                assert_eq!(raw, export.body.as_bytes(), "{name}");
                files.push((name.into(), raw));
            }
            assert_eq!(
                std::fs::read_dir(bundle.path()).unwrap().count(),
                if raw_expected { 3 } else { 2 },
                "{name}"
            );
            assert_eq!(
                meta.content_digest,
                crate::shares::compute_content_digest(&files).unwrap(),
                "{name}"
            );
            let (_, repeated) = documents_static_bundle(&export).unwrap();
            assert_eq!(meta.content_digest, repeated.content_digest, "{name}");
        }
    }

    #[test]
    fn documents_static_publish_uses_escaped_model_blocks() {
        let body = "# Heading & <tag>\n\n**Strong** and *em* and `inline`\n\n- one\n- two\n\n1. first\n2. second\n\n> quoted & text\n\n---\n\n```html\n<script>alert('x')</script>\n```\n\n[link](https://evil.example) ![image](https://evil.example/i.png)\n";
        let html = documents_static_page(body).unwrap();
        for expected in [
            "<h1>Heading &amp; &lt;tag&gt;</h1>",
            "<strong>Strong</strong>",
            "<em>em</em>",
            "<code>inline</code>",
            "<ul><li>one</li>",
            "<ol><li>first</li>",
            "<blockquote><p>quoted &amp; text</p></blockquote>",
            "<hr>",
            "<pre><code>&lt;script&gt;alert(&#39;x&#39;)&lt;/script&gt;</code></pre>",
            "[image: image]",
            "default-src 'none'",
        ] {
            assert!(html.contains(expected), "missing {expected}: {html}");
        }
        for forbidden in ["<script", "<img", "<a ", " src=", " href=", "{{content}}"] {
            assert!(!html.contains(forbidden), "unexpected {forbidden}: {html}");
        }
        assert!(documents_static_page(&"x\n\n".repeat(model::MAX_BLOCKS + 1)).is_err());
    }

    #[test]
    fn a_document_that_is_too_long_to_publish_names_the_limits() {
        let over = "x\n\n".repeat(model::MAX_BLOCKS + 1);
        let err = documents_operation_error_message(documents_static_page(&over).unwrap_err());
        assert!(
            err.starts_with("This document is too long to publish."),
            "{err}"
        );
        for limit in [model::MAX_BLOCKS, model::MAX_LIST_ITEMS, model::MAX_SPANS] {
            assert!(err.contains(&limit.to_string()), "missing {limit}: {err}");
        }
    }

    #[test]
    fn a_text_with_too_many_styles_is_refused_with_the_name_of_its_block() {
        // Each strong word is one piece, and so is each space between two.
        let styled = |mark: &str, words: usize| format!("{mark}{}", "**a** ".repeat(words));
        for (mark, block) in [
            ("# ", "heading"),
            ("", "paragraph"),
            ("> ", "quote"),
            ("- ", "list entry"),
        ] {
            documents_static_page(&styled(mark, model::MAX_SPANS / 2)).unwrap();
            let over = styled(mark, model::MAX_SPANS / 2 + 1);
            let err = documents_static_page(&over).unwrap_err().to_string();
            let limit = format!(
                "{} pieces of differently styled text in one ",
                model::MAX_SPANS
            );
            let (_, blocks) = err.split_once(&limit).unwrap();
            assert!(blocks.contains(block), "missing {block}: {err}");
        }
    }

    #[test]
    fn documents_static_share_counts_file_headings_against_the_block_cap() {
        let one = documents_static_share_page(&[("only.md".into(), "# Title\n\nBody.\n".into())])
            .unwrap();
        assert!(!one.contains("<h2>"), "{one}");
        assert!(one.contains("<h1>Title</h1>"), "{one}");

        let empty: Vec<_> = (0..model::MAX_BLOCKS)
            .map(|index| (format!("n{index}.md"), String::new()))
            .collect();
        let page = documents_static_share_page(&empty).unwrap();
        assert_eq!(page.matches("<h2>").count(), model::MAX_BLOCKS);
        let mut over = empty;
        over.push(("over.md".into(), String::new()));
        let err = documents_static_share_page(&over).unwrap_err();
        assert!(err.to_string().contains("too long"), "{err}");

        let almost = "x\n\n".repeat(model::MAX_BLOCKS - 1);
        let err =
            documents_static_share_page(&[("a.md".into(), almost), ("b.md".into(), String::new())])
                .unwrap_err();
        assert!(err.to_string().contains("too long"), "{err}");
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn documents_publish_and_unpublish_use_provider_plane() {
        let dir = test_home();
        let registry = Arc::new(ProviderRegistry::new());
        let content_provider = Arc::new(crate::content::ContentProvider::new(
            dir.path().to_path_buf(),
            Arc::downgrade(&registry),
        ));
        let content_provider_for_status = content_provider.clone();
        crate::provider_claims::replace_builtin(&registry, "test", content_provider.clone())
            .await
            .expect("test provider claim");
        registry
            .register_sub_provider("content", content_provider)
            .await
            .unwrap();
        crate::provider_claims::replace_builtin(
            &registry,
            "test",
            Arc::new(DocumentsProvider::new(
                dir.path().to_path_buf(),
                Arc::downgrade(&registry),
            )),
        )
        .await
        .expect("test provider claim");
        let ipfs_provider = Arc::new(MockIpfsProvider::new(TEST_CID));
        registry
            .register_sub_provider("ipfs", ipfs_provider.clone())
            .await
            .unwrap();

        let client = DocumentsClient::for_principal(registry, TEST_PRINCIPAL);
        let document = client.create(Some("Provider Plane")).await.unwrap();
        let document_owner = {
            let objects = crate::auth::PrincipalRootObjectMutation::acquire(dir.path()).unwrap();
            documents_load_metadata(&objects, &document.doc_did)
                .unwrap()
                .owner_did
        };
        client
            .save(
                &document.doc_did,
                "Provider Plane",
                "# Provider Plane\n\nRuntime-owned publish.\n",
                &document.revision,
            )
            .await
            .unwrap();

        let published = client.publish(&document.doc_did).await.unwrap();
        assert_eq!(published.cid, TEST_CID);
        assert_eq!(published.uri, format!("elastos://{TEST_CID}"));
        assert_eq!(published.route, format!("/s/{TEST_CID}/"));
        assert_eq!(*ipfs_provider.add_count.lock().await, 1);
        let paths = ipfs_provider.published_paths.lock().await.clone();
        let loaded = client.get(&document.doc_did).await.unwrap();
        let mut expected = vec![
            "index.html".to_string(),
            "_share.json".to_string(),
            "_elastos_object.json".to_string(),
            loaded.file_name.clone(),
        ];
        expected.sort();
        let mut actual = paths.clone();
        actual.sort();
        assert_eq!(
            actual, expected,
            "share contains only the static page, markdown and share/object metadata"
        );
        assert!(!paths.iter().any(|path| path.ends_with(".js")
            || path.ends_with(".wasm")
            || path == "capsule.json"
            || path.starts_with("src/")
            || path.ends_with(".rs")));
        let files = ipfs_provider.published_files.lock().await;
        assert_eq!(files[&loaded.file_name], loaded.body.as_bytes());
        let html = String::from_utf8(files["index.html"].clone()).unwrap();
        assert!(html.contains("<h1>Provider Plane</h1>"));
        assert!(html.contains("<p>Runtime-owned publish.</p>"));
        assert!(!html.contains("<script") && !html.contains("src=") && !html.contains("href="));
        drop(files);

        let republished = client.publish(&document.doc_did).await.unwrap();
        assert_eq!(republished.cid, TEST_CID);
        assert_eq!(
            *ipfs_provider.add_count.lock().await,
            1,
            "unchanged content must reuse the current CID"
        );

        let unpublished = client.unpublish(&document.doc_did).await.unwrap();
        assert_eq!(unpublished.cid, TEST_CID);
        assert_eq!(unpublished.uri, format!("elastos://{TEST_CID}"));
        assert_eq!(
            ipfs_provider.unpinned.lock().await.as_slice(),
            [TEST_CID.to_string()]
        );
        let status = content_provider_for_status
            .send_raw(&json!({
                "op": "status",
                "cid": TEST_CID,
            }))
            .await
            .unwrap();
        assert_eq!(
            status["data"]["receipt"]["payload"]["publisher_did"],
            document_owner
        );

        let loaded = client.get(&document.doc_did).await.unwrap();
        assert_eq!(loaded.latest_published_cid, None);
    }

    #[cfg(unix)]
    #[tokio::test]
    #[ignore = "requires ELASTOS_LIVE_IPFS_PROVIDER_BIN and ELASTOS_LIVE_IPFS_DATA_DIR"]
    async fn documents_live_ipfs_publish_provider_route_smoke() {
        let heavy = crate::test_support::enter_heavy_test().await;
        let Ok(ipfs_provider_bin) = std::env::var("ELASTOS_LIVE_IPFS_PROVIDER_BIN") else {
            eprintln!(
                "skipping live Documents publish smoke: ELASTOS_LIVE_IPFS_PROVIDER_BIN unset"
            );
            return;
        };
        let Ok(ipfs_data_dir) = std::env::var("ELASTOS_LIVE_IPFS_DATA_DIR") else {
            eprintln!("skipping live Documents publish smoke: ELASTOS_LIVE_IPFS_DATA_DIR unset");
            return;
        };
        let ipfs_provider_bin = PathBuf::from(ipfs_provider_bin);
        let ipfs_data_dir = PathBuf::from(ipfs_data_dir);
        assert!(
            ipfs_provider_bin.is_file(),
            "ipfs-provider missing: {}",
            ipfs_provider_bin.display()
        );
        assert!(
            ipfs_data_dir.is_dir(),
            "IPFS data dir missing: {}",
            ipfs_data_dir.display()
        );

        let dir = Arc::new(test_home());
        let registry = Arc::new(ProviderRegistry::new());
        let ipfs_config = elastos_runtime::provider::BridgeProviderConfig {
            base_path: ipfs_data_dir.to_string_lossy().to_string(),
            ..Default::default()
        };
        let bridge = Arc::new(
            crate::test_support::on_provider_runtime(
                elastos_runtime::provider::ProviderBridge::spawn_ipfs(
                    &crate::test_support::fixture_executable(&ipfs_provider_bin),
                    ipfs_config,
                    &ipfs_data_dir,
                ),
            )
            .await
            .expect("spawn live ipfs-provider"),
        );
        let settling = bridge.clone();
        let dir_hold = dir.clone();
        heavy.on_release(async move {
            let _ = settling.shutdown().await;
            drop(dir_hold);
        });
        let ipfs_provider: Arc<dyn Provider> = Arc::new(
            elastos_runtime::provider::CapsuleProvider::with_scheme(Arc::clone(&bridge), "ipfs"),
        );
        registry
            .register_sub_provider("ipfs", ipfs_provider)
            .await
            .unwrap();
        let content_provider = Arc::new(crate::content::ContentProvider::new(
            dir.path().to_path_buf(),
            Arc::downgrade(&registry),
        ));
        crate::provider_claims::replace_builtin(&registry, "test", content_provider.clone())
            .await
            .expect("test provider claim");
        registry
            .register_sub_provider("content", content_provider)
            .await
            .unwrap();
        crate::provider_claims::replace_builtin(
            &registry,
            "test",
            Arc::new(DocumentsProvider::new(
                dir.path().to_path_buf(),
                Arc::downgrade(&registry),
            )),
        )
        .await
        .expect("test provider claim");

        let client = DocumentsClient::for_principal(registry, TEST_PRINCIPAL);
        let document = client.create(Some("Live Provider Plane")).await.unwrap();
        client
            .save(
                &document.doc_did,
                "Live Provider Plane",
                "# Live Provider Plane\n\nRuntime-owned publish through Kubo.\n",
                &document.revision,
            )
            .await
            .unwrap();

        let published = client.publish(&document.doc_did).await.unwrap();
        assert!(!published.cid.trim().is_empty());
        assert_eq!(published.uri, format!("elastos://{}", published.cid));
        assert_eq!(published.route, format!("/s/{}/", published.cid));

        let loaded = client.get(&document.doc_did).await.unwrap();
        assert_eq!(
            loaded.latest_published_cid.as_deref(),
            Some(published.cid.as_str())
        );

        bridge
            .shutdown()
            .await
            .expect("shutdown live ipfs-provider");
        println!("documents live IPFS provider route cid={}", published.cid);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn documents_publish_requires_content_provider() {
        let dir = test_home();
        let registry = Arc::new(ProviderRegistry::new());
        crate::provider_claims::replace_builtin(
            &registry,
            "test",
            Arc::new(DocumentsProvider::new(
                dir.path().to_path_buf(),
                Arc::downgrade(&registry),
            )),
        )
        .await
        .expect("test provider claim");
        let client = DocumentsClient::for_principal(registry, TEST_PRINCIPAL);
        let document = client.create(Some("Draft")).await.unwrap();

        let err = client.publish(&document.doc_did).await.unwrap_err();
        assert_eq!(err.to_string(), "Publishing is unavailable on this device.");
    }

    #[cfg(unix)]
    #[test]
    fn documents_delete_removes_object_and_working_copy() {
        let dir = test_home();
        let document =
            documents_create_local(dir.path(), TEST_PRINCIPAL, Some("Delete Me")).unwrap();
        let body_path = documents_root(dir.path(), TEST_PRINCIPAL)
            .unwrap()
            .join(&document.file_name);
        let metadata_dir = documents_metadata_root(dir.path())
            .unwrap()
            .join(&document.doc_did);

        assert!(body_path.is_file());
        assert!(metadata_dir.join("document.json").is_file());

        documents_delete_local(dir.path(), TEST_PRINCIPAL, &document.doc_did).unwrap();

        assert!(!body_path.exists());
        assert!(!metadata_dir.exists());
        assert!(documents_load_summary(dir.path(), TEST_PRINCIPAL)
            .unwrap()
            .documents
            .is_empty());
        assert!(documents_load_document(dir.path(), TEST_PRINCIPAL, &document.doc_did).is_err());
    }
}
