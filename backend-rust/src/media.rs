use std::{env, path::PathBuf};

use axum::{
    Json,
    body::Body,
    extract::{Multipart, Path, State},
    http::{HeaderMap, HeaderValue, StatusCode, header},
    response::Response,
};
use serde_json::{Value, json};
use sqlx::{FromRow, Row};

use crate::{ApiError, AppState, auth};

const CV_MODEL_TYPE: &str = "App\\Models\\Cv";
const MAX_CV_BYTES: usize = 10 * 1024 * 1024;

#[derive(Debug, FromRow)]
struct MediaRow {
    id: i64,
    file_name: String,
    mime_type: Option<String>,
    size: i64,
    updated_at: Option<chrono::NaiveDateTime>,
}

pub(crate) async fn cv_metadata(State(state): State<AppState>) -> Result<Json<Value>, ApiError> {
    let media = cv_media(&state).await?;
    let data = media.map(|media| {
        json!({
            "file_name": media.file_name,
            "updated_at": media.updated_at,
            "size_bytes": media.size
        })
    });
    Ok(Json(json!({"data": data})))
}

pub(crate) async fn cv_download(State(state): State<AppState>) -> Result<Response, ApiError> {
    let media = cv_media(&state)
        .await?
        .ok_or_else(|| ApiError::NotFound("No CV file is available.".into()))?;
    let path = find_media_path(media.id, &media.file_name)
        .await?
        .ok_or_else(|| ApiError::NotFound("No CV file is available.".into()))?;
    let bytes = tokio::fs::read(path)
        .await
        .map_err(|_| ApiError::Unavailable("media storage is unavailable"))?;
    let mime_type = match media.mime_type.as_deref() {
        Some("application/pdf") => "application/pdf",
        Some("application/msword") => "application/msword",
        Some("application/vnd.openxmlformats-officedocument.wordprocessingml.document") => {
            "application/vnd.openxmlformats-officedocument.wordprocessingml.document"
        }
        _ => "application/octet-stream",
    };
    let disposition = format!("attachment; filename=\"{}\"", media.file_name);
    let mut response = Response::new(Body::from(bytes));
    *response.status_mut() = StatusCode::OK;
    response
        .headers_mut()
        .insert(header::CONTENT_TYPE, HeaderValue::from_static(mime_type));
    response.headers_mut().insert(
        header::CONTENT_DISPOSITION,
        HeaderValue::from_str(&disposition).map_err(|_| ApiError::Internal)?,
    );
    response.headers_mut().insert(
        header::CONTENT_LENGTH,
        HeaderValue::from_str(&media.size.to_string()).map_err(|_| ApiError::Internal)?,
    );
    response
        .headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    Ok(response)
}

pub(crate) async fn upload_cv(
    State(state): State<AppState>,
    headers: HeaderMap,
    mut multipart: Multipart,
) -> Result<(StatusCode, Json<Value>), ApiError> {
    let admin = auth::require_admin_2fa(&state, &headers).await?;
    auth::verify_admin_csrf(&headers, &admin)?;
    let mut upload: Option<(String, String, Vec<u8>)> = None;
    while let Some(mut field) = multipart
        .next_field()
        .await
        .map_err(|_| ApiError::BadRequest("The uploaded CV form is invalid.".into()))?
    {
        if field.name() != Some("file") || upload.is_some() {
            return Err(ApiError::BadRequest(
                "Provide exactly one uploaded file in the `file` field.".into(),
            ));
        }
        let filename = field
            .file_name()
            .map(str::to_owned)
            .ok_or_else(|| ApiError::BadRequest("The uploaded file needs a filename.".into()))?;
        let mut bytes = Vec::new();
        while let Some(chunk) = field
            .chunk()
            .await
            .map_err(|_| ApiError::BadRequest("The uploaded CV file is invalid.".into()))?
        {
            if bytes.len().saturating_add(chunk.len()) > MAX_CV_BYTES {
                return Err(ApiError::BadRequest(
                    "The CV file may not exceed 10 MB.".into(),
                ));
            }
            bytes.extend_from_slice(&chunk);
        }
        let (filename, mime_type) = validate_cv_file(&filename, &bytes)?;
        upload = Some((filename, mime_type, bytes));
    }
    let (file_name, mime_type, bytes) =
        upload.ok_or_else(|| ApiError::BadRequest("A CV file is required.".into()))?;

    let root = media_root();
    let mut tx = state.db.begin().await?;
    sqlx::query("INSERT INTO cvs (id) VALUES (1) ON CONFLICT (id) DO NOTHING")
        .execute(&mut *tx)
        .await?;
    sqlx::query("SELECT id FROM cvs WHERE id = 1 FOR UPDATE")
        .fetch_one(&mut *tx)
        .await?;
    let previous = sqlx::query(
        "SELECT id, file_name FROM media WHERE model_type = $1 AND model_id = 1 AND collection_name = 'cv'",
    )
    .bind(CV_MODEL_TYPE)
    .fetch_all(&mut *tx)
    .await?
    .into_iter()
    .map(|row| (row.get::<i64, _>("id"), row.get::<String, _>("file_name")))
    .collect::<Vec<_>>();
    let media_id: i64 = sqlx::query_scalar(
        "INSERT INTO media (model_type, model_id, collection_name, name, file_name, mime_type, \
         disk, conversions_disk, size, manipulations, custom_properties, generated_conversions, \
         responsive_images, created_at, updated_at) \
         VALUES ($1, 1, 'cv', 'cv', $2, $3, 'local', NULL, $4, '{}'::JSONB, '{}'::JSONB, \
         '{}'::JSONB, '{}'::JSONB, now(), now()) RETURNING id",
    )
    .bind(CV_MODEL_TYPE)
    .bind(&file_name)
    .bind(&mime_type)
    .bind(
        i64::try_from(bytes.len())
            .map_err(|_| ApiError::BadRequest("The CV file is too large.".into()))?,
    )
    .fetch_one(&mut *tx)
    .await?;

    let directory = root.join(media_id.to_string());
    let destination = directory.join(&file_name);
    let temporary = directory.join(format!(".{file_name}.upload"));
    let write_result = async {
        tokio::fs::create_dir_all(&directory).await?;
        let mut file = tokio::fs::File::create(&temporary).await?;
        use tokio::io::AsyncWriteExt;
        file.write_all(&bytes).await?;
        file.sync_all().await?;
        tokio::fs::rename(&temporary, &destination).await
    }
    .await;
    if write_result.is_err() {
        let _ = tokio::fs::remove_file(&temporary).await;
        let _ = tokio::fs::remove_file(&destination).await;
        return Err(ApiError::Unavailable("media storage is unavailable"));
    }
    sqlx::query(
        "DELETE FROM media WHERE model_type = $1 AND model_id = 1 AND collection_name = 'cv' AND id <> $2",
    )
    .bind(CV_MODEL_TYPE)
    .bind(media_id)
    .execute(&mut *tx)
    .await?;
    if tx.commit().await.is_err() {
        let _ = tokio::fs::remove_file(&destination).await;
        return Err(ApiError::Internal);
    }
    for (old_id, old_name) in previous {
        if let Some(old_path) = find_media_path(old_id, &old_name).await? {
            let _ = tokio::fs::remove_file(old_path).await;
        }
    }
    let saved = sqlx::query_as::<_, MediaRow>(
        "SELECT id, file_name, mime_type, size, updated_at FROM media WHERE id = $1",
    )
    .bind(media_id)
    .fetch_one(&state.db)
    .await?;
    Ok((
        StatusCode::CREATED,
        Json(json!({"data": {
            "id": saved.id,
            "file_name": saved.file_name,
            "size_bytes": saved.size,
            "mime_type": saved.mime_type,
            "updated_at": saved.updated_at
        }})),
    ))
}

pub(crate) async fn public_media(
    State(state): State<AppState>,
    Path(id): Path<i64>,
) -> Result<Response, ApiError> {
    let media = sqlx::query_as::<_, MediaRow>(
        "SELECT id, file_name, mime_type, size, updated_at FROM media WHERE id = $1 \
         AND collection_name IN ('blog_image', 'portfolio_image', 'featured_image') \
         AND ((model_type = 'App\\Models\\BlogPost' AND EXISTS (SELECT 1 FROM blog_posts b \
         WHERE b.id = media.model_id AND b.featured_image_media_id = media.id AND b.status = 'published' \
         AND b.deleted_at IS NULL AND b.published_at <= now())) OR \
         (model_type = 'App\\Models\\PortfolioProject' AND EXISTS (SELECT 1 FROM portfolio_projects p \
         WHERE p.id = media.model_id AND p.featured_image_media_id = media.id AND p.deleted_at IS NULL)))",
    )
    .bind(id)
    .fetch_optional(&state.db)
    .await?
    .ok_or_else(|| ApiError::NotFound("Media not found.".into()))?;
    stream_media(media).await
}

async fn cv_media(state: &AppState) -> Result<Option<MediaRow>, ApiError> {
    sqlx::query_as::<_, MediaRow>(
        "SELECT id, file_name, mime_type, size, updated_at FROM media \
         WHERE model_type = $1 AND model_id = 1 AND collection_name = 'cv' \
         ORDER BY order_column DESC NULLS LAST, id DESC LIMIT 1",
    )
    .bind(CV_MODEL_TYPE)
    .fetch_optional(&state.db)
    .await
    .map_err(ApiError::from)
}

async fn stream_media(media: MediaRow) -> Result<Response, ApiError> {
    let path = find_media_path(media.id, &media.file_name)
        .await?
        .ok_or_else(|| ApiError::NotFound("Media not found.".into()))?;
    let bytes = tokio::fs::read(path)
        .await
        .map_err(|_| ApiError::Unavailable("media storage is unavailable"))?;
    let content_type = match media.mime_type.as_deref() {
        Some("image/jpeg") => HeaderValue::from_static("image/jpeg"),
        Some("image/png") => HeaderValue::from_static("image/png"),
        Some("image/webp") => HeaderValue::from_static("image/webp"),
        _ => HeaderValue::from_static("application/octet-stream"),
    };
    let disposition = format!("inline; filename=\"{}\"", media.file_name);
    let mut response = Response::new(Body::from(bytes));
    response
        .headers_mut()
        .insert(header::CONTENT_TYPE, content_type);
    response.headers_mut().insert(
        header::CONTENT_DISPOSITION,
        HeaderValue::from_str(&disposition).map_err(|_| ApiError::Internal)?,
    );
    response.headers_mut().insert(
        header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );
    Ok(response)
}

pub(crate) async fn find_media_path(id: i64, file_name: &str) -> Result<Option<PathBuf>, ApiError> {
    find_media_path_in_root(&media_root(), id, file_name)
        .await
        .map_err(|_| ApiError::Unavailable("media storage is unavailable"))
}

async fn find_media_path_in_root(
    root: &std::path::Path,
    id: i64,
    file_name: &str,
) -> std::io::Result<Option<PathBuf>> {
    let canonical_root = match tokio::fs::canonicalize(root).await {
        Ok(path) => path,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error),
    };
    let candidates = [
        root.join(id.to_string()).join(file_name),
        root.join("app/public").join(id.to_string()).join(file_name),
        root.join("app/private")
            .join(id.to_string())
            .join(file_name),
    ];
    for candidate in candidates {
        let Ok(path) = tokio::fs::canonicalize(candidate).await else {
            continue;
        };
        if path.starts_with(&canonical_root)
            && tokio::fs::metadata(&path)
                .await
                .is_ok_and(|metadata| metadata.is_file())
        {
            return Ok(Some(path));
        }
    }
    Ok(None)
}

pub(crate) fn media_root() -> PathBuf {
    env::var_os("MEDIA_ROOT")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("/var/lib/portfolio/media"))
}

fn validate_cv_file(filename: &str, bytes: &[u8]) -> Result<(String, String), ApiError> {
    if bytes.is_empty() || bytes.len() > MAX_CV_BYTES {
        return Err(ApiError::BadRequest(
            "The CV file must contain 1 byte to 10 MB.".into(),
        ));
    }
    let basename = filename.rsplit(['/', '\\']).next().unwrap_or_default();
    let sanitized = basename
        .chars()
        .take(200)
        .map(|character| {
            if character.is_ascii_alphanumeric() || matches!(character, '.' | '-' | '_') {
                character
            } else {
                '_'
            }
        })
        .collect::<String>()
        .trim_start_matches('.')
        .to_owned();
    let extension = sanitized.rsplit_once('.').map(|(_, extension)| extension);
    let (mime_type, signature_valid) = match extension.map(str::to_ascii_lowercase).as_deref() {
        Some("pdf") => ("application/pdf", bytes.starts_with(b"%PDF-")),
        Some("doc") => (
            "application/msword",
            bytes.starts_with(&[0xD0, 0xCF, 0x11, 0xE0, 0xA1, 0xB1, 0x1A, 0xE1]),
        ),
        Some("docx") => (
            "application/vnd.openxmlformats-officedocument.wordprocessingml.document",
            bytes.starts_with(b"PK\x03\x04"),
        ),
        _ => {
            return Err(ApiError::BadRequest(
                "The CV must be a PDF, DOC, or DOCX file.".into(),
            ));
        }
    };
    if !signature_valid || sanitized.is_empty() {
        return Err(ApiError::BadRequest(
            "The uploaded CV file is invalid.".into(),
        ));
    }
    Ok((sanitized, mime_type.to_owned()))
}

#[cfg(test)]
mod tests {
    use super::find_media_path_in_root;
    use std::{path::PathBuf, time::SystemTime};

    fn temporary_root() -> PathBuf {
        std::env::temp_dir().join(format!(
            "portfolio-media-test-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(SystemTime::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ))
    }

    #[tokio::test]
    async fn media_lookup_rejects_traversal_and_symlinks_outside_root() {
        let parent = temporary_root();
        let root = parent.join("media");
        let media_dir = root.join("17");
        tokio::fs::create_dir_all(&media_dir).await.unwrap();
        tokio::fs::write(parent.join("outside.txt"), b"outside")
            .await
            .unwrap();
        tokio::fs::write(media_dir.join("inside.txt"), b"inside")
            .await
            .unwrap();

        assert!(
            find_media_path_in_root(&root, 17, "../../outside.txt")
                .await
                .unwrap()
                .is_none()
        );
        assert!(
            find_media_path_in_root(&root, 17, "inside.txt")
                .await
                .unwrap()
                .is_some()
        );

        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(parent.join("outside.txt"), media_dir.join("linked.txt"))
                .unwrap();
            assert!(
                find_media_path_in_root(&root, 17, "linked.txt")
                    .await
                    .unwrap()
                    .is_none()
            );
        }

        tokio::fs::remove_dir_all(parent).await.unwrap();
    }
}
