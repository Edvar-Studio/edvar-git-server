/*
edvar-git-server - A simple git server.
Copyright (C) 2026  Edvar Studio - connect@edvarstudio.com

This program is free software: you can redistribute it and/or modify
it under the terms of the GNU General Public License as published by
the Free Software Foundation, either version 3 of the License, or
(at your option) any later version.

This program is distributed in the hope that it will be useful,
but WITHOUT ANY WARRANTY; without even the implied warranty of
MERCHANTABILITY or FITNESS FOR A PARTICULAR PURPOSE.  See the
GNU General Public License for more details.

You should have received a copy of the GNU General Public License
along with this program.  If not, see <https://www.gnu.org/licenses/>.
*/

use axum::{
    body::Body,
    extract::DefaultBodyLimit,
    http::{self, Uri},
    routing::post,
};
use faccess::PathExt;
use sha2::Digest;
use std::collections::HashMap;
use tokio::io::AsyncReadExt;
use tokio_stream::StreamExt;
use tokio_util::io::ReaderStream;
use tracing::{debug, error};

use axum::{
    Json,
    extract::{Path, State},
    http::{
        HeaderMap,
        header::{ACCEPT, CONTENT_TYPE},
    },
    response::{IntoResponse, Response},
};
use serde::{Deserialize, Serialize};

use crate::AppState;

pub fn create_lfs_router() -> axum::Router<AppState> {
    axum::Router::<AppState>::new()
        .route("/objects/batch", post(handle_batch))
        .route(
            "/transfer/_basic/{oid}",
            axum::routing::get(handle_download_objects_basic)
                .layer(DefaultBodyLimit::disable())
                .post(handle_verify_objects_basic)
                .layer(DefaultBodyLimit::disable())
                .put(handle_upload_objects_basic)
                .layer(DefaultBodyLimit::disable()),
        )
}

const LFS_JSON_MIME_TYPE: &str = "application/vnd.git-lfs+json";

fn format_lfs_basic_transfer_url(
    base_addr: &axum::http::Uri,
    repo_owner: &str,
    repo_id: &str,
    oid: &str,
) -> Result<Uri, http::Error> {
    Uri::builder()
        .scheme(base_addr.scheme_str().unwrap_or("http"))
        .authority(base_addr.authority().map(|a| a.as_str()).unwrap_or(""))
        .path_and_query(format!(
            "/{}/{}/info/lfs/transfer/_basic/{}",
            repo_owner, repo_id, oid
        ))
        .build()
}

#[derive(Deserialize, Serialize, Debug)]
struct BatchRequestRef {
    name: String,
}

#[derive(Deserialize, Serialize, Debug)]
struct BatchRequestObject {
    oid: String,
    size: u64,
}

#[derive(Deserialize, Serialize, Debug)]
struct BatchRequest {
    operation: String,
    transfers: Option<Vec<String>>,
    #[serde(rename = "ref")]
    ref_: Option<BatchRequestRef>,
    objects: Vec<BatchRequestObject>,
    hash_algo: Option<String>,
}

#[derive(Deserialize, Serialize, Debug, Clone)]
struct BatchResponseObjectAction {
    href: String,
    header: Option<HashMap<String, String>>,
    expires_in: Option<u64>,
    expires_at: Option<String>,
}

#[derive(Deserialize, Serialize, Debug)]
struct BatchResponseObjectError {
    code: u16,
    message: String,
}

#[derive(Deserialize, Serialize, Debug)]
struct BatchResponseObject {
    oid: String,
    size: u64,
    authenticated: bool,
    actions: Option<HashMap<String, BatchResponseObjectAction>>,
    error: Option<BatchResponseObjectError>,
}

#[derive(Deserialize, Serialize)]
struct BatchResponse {
    transfer: String,
    objects: Vec<BatchResponseObject>,
    hash_algo: Option<String>,
}

async fn handle_batch(
    State(state): State<AppState>,
    Path((repo_owner, repo_id)): Path<(String, String)>,
    headers: HeaderMap,
    Json(batch_request): Json<BatchRequest>,
) -> Response {
    match headers.get(ACCEPT) {
        Some(accept_header) if accept_header == LFS_JSON_MIME_TYPE => {}
        _ => {
            return (
                axum::http::StatusCode::NOT_ACCEPTABLE,
                "Missing or invalid LFS Accept header",
            )
                .into_response();
        }
    }
    let mut _charset = "utf-8";
    let mut _boundary_type: Option<&str> = None;
    match headers.get(CONTENT_TYPE) {
        Some(content_type_header) => {
            let content_type_str = content_type_header.to_str().unwrap_or("").trim();
            // Parse the Content-Type header. <type-str>; <param>=<value>
            let parts: Vec<&str> = content_type_str.split(';').map(|s| s.trim()).collect();
            if parts.is_empty() || parts[0] != LFS_JSON_MIME_TYPE {
                return (
                    axum::http::StatusCode::BAD_REQUEST,
                    "Missing or invalid LFS Content-Type header",
                )
                    .into_response();
            }
            _charset = parts
                .iter()
                .find_map(|part| {
                    if part.starts_with("charset=") {
                        Some(part.trim_start_matches("charset=").trim())
                    } else {
                        None
                    }
                })
                .unwrap_or("utf-8");
            _boundary_type = parts.iter().find_map(|part| {
                if part.starts_with("boundary=") {
                    Some(part.trim_start_matches("boundary=").trim())
                } else {
                    None
                }
            });
        }
        _ => {
            return (
                axum::http::StatusCode::BAD_REQUEST,
                "Missing or invalid LFS Content-Type header",
            )
                .into_response();
        }
    }

    if batch_request.operation != "download" && batch_request.operation != "upload" {
        return (
            axum::http::StatusCode::BAD_REQUEST,
            "Invalid operation in batch request",
        )
            .into_response();
    }

    let transfer = match batch_request.transfers {
        Some(ref transfers) => {
            if !transfers.contains(&"basic".to_string()) {
                return (
                    axum::http::StatusCode::BAD_REQUEST,
                    "Unsupported transfer type in batch request",
                )
                    .into_response();
            }
            "basic".to_string()
        }
        None => {
            // Assume "basic" transfer if no transfers are specified.
            "basic".to_string()
        }
    };
    let create_batch_response_object = async |object: &BatchRequestObject| -> BatchResponseObject {
        let exists = is_existing_object_sha256_matching_oid(&state, &object.oid).await;
        let obj_url = match format_lfs_basic_transfer_url(
            &state.base_addr,
            repo_owner.as_str(),
            repo_id.as_str(),
            &object.oid,
        ) {
            Ok(uri) => uri.to_string(),
            Err(e) => {
                eprintln!("Failed to format LFS basic transfer URL: {}", e);
                return BatchResponseObject {
                    oid: object.oid.clone(),
                    size: object.size,
                    authenticated: false,
                    actions: None,
                    error: Some(BatchResponseObjectError {
                        code: 500,
                        message: "Failed to format LFS basic transfer URL".to_string(),
                    }),
                };
            }
        };
        let obj_act = BatchResponseObjectAction {
            href: obj_url,
            header: None,
            expires_in: Some(3600),
            expires_at: None,
        };

        BatchResponseObject {
            oid: object.oid.clone(),
            size: object.size,
            authenticated: true,
            error: match batch_request.operation.as_str() {
                "upload" => None,
                "download" => match exists {
                    true => None,
                    false => Some(BatchResponseObjectError {
                        code: 404,
                        message: "Object not found".to_string(),
                    }),
                },
                _ => None,
            },
            actions: match batch_request.operation.as_str() {
                "upload" => match exists {
                    true => None,
                    false => Some(HashMap::from([
                        ("upload".into(), obj_act.clone()),
                        ("verify".into(), obj_act),
                    ])),
                },
                "download" => match exists {
                    true => Some(HashMap::from([("download".into(), obj_act)])),
                    false => None,
                },
                _ => None,
            },
        }
    };
    // Process batch requests.
    let response = BatchResponse {
        hash_algo: match batch_request.hash_algo {
            Some(algo) => Some(algo),
            None => Some("sha256".to_string()),
        },
        transfer: transfer,
        objects: futures::future::join_all(
            batch_request
                .objects
                .iter()
                .map(create_batch_response_object),
        )
        .await,
    };

    return Response::builder()
        .status(axum::http::StatusCode::OK)
        .header(CONTENT_TYPE, LFS_JSON_MIME_TYPE)
        .body(serde_json::to_string(&response).unwrap().into())
        .unwrap();
}

fn get_lfs_object_path_from_oid(state: &AppState, oid: &str) -> std::path::PathBuf {
    std::path::Path::new(&state.lfs_dir)
        .join(oid.get(0..2).unwrap_or(""))
        .join(oid.get(2..4).unwrap_or(""))
        .join(oid)
}

async fn is_existing_object_sha256_matching_oid(state: &AppState, oid: &str) -> bool {
    let obj_path = get_lfs_object_path_from_oid(state, oid);
    if !obj_path.exists() || !obj_path.readable() || !obj_path.is_file() {
        return false;
    }
    let decoded_hex = hex::decode(oid).ok().unwrap_or(Vec::new());
    let expected_hash =
        sha2::digest::Output::<sha2::Sha256>::from_iter(decoded_hex.iter().map(|&b| b));

    let mut file_hash = sha2::Sha256::new();
    if let Ok(file) = tokio::fs::File::open(obj_path).await {
        let mut reader = tokio::io::BufReader::new(file);
        loop {
            let mut buf = vec![0u8; 8192];
            let read_n = reader.read_buf(&mut buf).await.unwrap_or(0);
            if read_n == 0 {
                break;
            }
            file_hash.update(&buf[..read_n]);
        }
    }
    let hash = file_hash.finalize();

    hash == expected_hash
}

// TODO: Later check if the repo has a real request for the upload and add a authentication step for these.
async fn handle_upload_objects_basic(
    State(state): State<AppState>,
    Path((_repo_owner, _repo_id, oid)): Path<(String, String, String)>,
    body: Body,
) -> Response {
    // If already existing, return 200 OK.
    let p = get_lfs_object_path_from_oid(&state, &oid);
    if p.exists() && is_existing_object_sha256_matching_oid(&state, &oid).await {
        debug!("Object already exists: {:?}", p);
        return Response::builder()
            .status(axum::http::StatusCode::OK)
            .body("Object already exists".into())
            .unwrap();
    }
    // Write the data to the appropriate location in the data directory.
    let mut stream = body.into_data_stream();
    debug!("Writing new object to path: {:?}", p);
    let parent_dir = p.parent().unwrap();
    match std::fs::create_dir_all(parent_dir) {
        Ok(_) => {}
        Err(e) => {
            error!("Failed to create directories: {}", e);
            return Response::builder()
                .status(axum::http::StatusCode::INTERNAL_SERVER_ERROR)
                .body("Internal server error.".into())
                .unwrap();
        }
    }
    let mut written_sha = sha2::Sha256::new();
    match std::fs::File::create(p) {
        Ok(mut file) => {
            while let Some(chunk) = stream.next().await {
                match chunk {
                    Ok(bytes) => {
                        written_sha.update(&bytes);
                        if let Err(e) = std::io::Write::write_all(&mut file, &bytes) {
                            error!("Failed to write to file: {}", e);
                            return Response::builder()
                                .status(axum::http::StatusCode::INTERNAL_SERVER_ERROR)
                                .body("Internal server error.".into())
                                .unwrap();
                        }
                    }
                    Err(e) => {
                        error!("Failed to read chunk from body: {}", e);
                        return Response::builder()
                            .status(axum::http::StatusCode::INTERNAL_SERVER_ERROR)
                            .body("Internal server error.".into())
                            .unwrap();
                    }
                }
            }
        }
        Err(e) => {
            error!("Failed to create file: {}", e);
            return Response::builder()
                .status(axum::http::StatusCode::INTERNAL_SERVER_ERROR)
                .body("Internal server error.".into())
                .unwrap();
        }
    }

    let computed_hash = written_sha.finalize();
    let computed_hash_hex = hex::decode(oid).ok().unwrap_or(Vec::new());
    if computed_hash_hex.is_empty() {
        return Response::builder()
            .status(axum::http::StatusCode::INTERNAL_SERVER_ERROR)
            .body("Internal server error.".into())
            .unwrap();
    }

    if computed_hash.as_slice() != computed_hash_hex.as_slice() {
        error!(
            "Hash mismatch: computed {:?}, expected {:?}",
            computed_hash, computed_hash_hex
        );
        return Response::builder()
            .status(axum::http::StatusCode::BAD_REQUEST)
            .body("Hash mismatch.".into())
            .unwrap();
    }

    return Response::builder()
        .status(axum::http::StatusCode::OK)
        .body("".into())
        .unwrap();
}

async fn handle_download_objects_basic(
    State(state): State<AppState>,
    Path((_repo_owner, _repo_id, oid)): Path<(String, String, String)>,
) -> Response {
    // Check if the object exists in the data directory.
    let obj_path = get_lfs_object_path_from_oid(&state, &oid);
    if !is_existing_object_sha256_matching_oid(&state, &oid).await {
        return Response::builder()
            .status(axum::http::StatusCode::NOT_FOUND)
            .body("Object not found or its data is corrupt.".into())
            .unwrap();
    }

    let exists_res = std::fs::exists(&obj_path);
    if exists_res.is_err() {
        return Response::builder()
            .status(axum::http::StatusCode::INTERNAL_SERVER_ERROR)
            .body("Internal server error.".into())
            .unwrap();
    } else if !exists_res.unwrap() {
        return Response::builder()
            .status(axum::http::StatusCode::NOT_FOUND)
            .body("Object not found".into())
            .unwrap();
    }

    let file_stream = match tokio::fs::File::open(&obj_path).await {
        Ok(f) => ReaderStream::new(f),
        Err(e) => {
            error!("Failed to open file: {}", e);
            return Response::builder()
                .status(axum::http::StatusCode::INTERNAL_SERVER_ERROR)
                .body("Internal server error.".into())
                .unwrap();
        }
    };

    // Upload the file as a stream in the response body.
    return Response::builder()
        .status(200)
        .header(CONTENT_TYPE, "application/octet-stream")
        .body(Body::from_stream(file_stream))
        .unwrap();
}

async fn handle_verify_objects_basic(
    State(state): State<AppState>,
    Path((_repo_owner, _repo_id, oid)): Path<(String, String, String)>,
) -> Response {
    // Check if the object exists in the data directory.
    let obj_path = get_lfs_object_path_from_oid(&state, &oid);

    let exists_res = std::fs::exists(&obj_path);
    if exists_res.is_err() {
        return Response::builder()
            .status(axum::http::StatusCode::INTERNAL_SERVER_ERROR)
            .body("Internal server error.".into())
            .unwrap();
    } else if !exists_res.unwrap() {
        return Response::builder()
            .status(axum::http::StatusCode::NOT_FOUND)
            .body("Object not found".into())
            .unwrap();
    }
    return Response::builder()
        .status(axum::http::StatusCode::OK)
        .body("Verification successful".into())
        .unwrap();
}
