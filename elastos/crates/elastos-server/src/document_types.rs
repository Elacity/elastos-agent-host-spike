use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DocumentsListItem {
    pub doc_did: String,
    pub document_uri: String,
    pub title: String,
    pub file_name: String,
    pub working_copy_uri: String,
    pub updated_at: u64,
    #[serde(default)]
    pub latest_published_cid: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DocumentsDocumentView {
    pub revision: String,
    pub doc_did: String,
    pub document_uri: String,
    pub title: String,
    pub file_name: String,
    pub working_copy_uri: String,
    pub body: String,
    pub created_at: u64,
    pub updated_at: u64,
    #[serde(default)]
    pub latest_published_cid: Option<String>,
    #[serde(default)]
    pub publish_history: Vec<DocumentsPublishRecord>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct DocumentsSaveRequest {
    pub title: String,
    pub body: String,
    pub if_revision: String,
}

#[derive(Debug, Clone, Deserialize)]
pub struct DocumentsImportChatAttachmentRequest {
    pub attachment_id: String,
    pub file_name: String,
    #[serde(default)]
    pub mime: Option<String>,
    pub body: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DocumentsPublishRecord {
    pub cid: String,
    pub published_at: u64,
    pub content_digest: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DocumentsPublishExport {
    pub doc_did: String,
    pub title: String,
    pub file_name: String,
    pub owner_did: String,
    pub body: String,
    pub next_version: u64,
    #[serde(default)]
    pub latest_published_cid: Option<String>,
    #[serde(default)]
    pub latest_published_content_digest: Option<String>,
    #[serde(default)]
    pub latest_published_at: Option<u64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DocumentsPublishResponse {
    pub uri: String,
    pub route: String,
    pub cid: String,
    pub published_at: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DocumentsUnpublishResponse {
    pub uri: String,
    pub cid: String,
}
