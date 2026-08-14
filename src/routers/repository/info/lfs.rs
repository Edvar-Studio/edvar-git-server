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

use axum::{body::Body, extract::DefaultBodyLimit, http::Uri, routing::post};
use std::collections::HashMap;
use tokio_stream::StreamExt;
use tokio_util::io::ReaderStream;

use axum::{
    Json,
    extract::{Path, State},
    http::{
        HeaderMap,
        header::{ACCEPT, CONTENT_TYPE},
    },
    response::{IntoResponse, Response},
};
use log::{debug, error};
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
) -> Uri {
    Uri::builder()
        .scheme(base_addr.scheme_str().unwrap_or("http"))
        .authority(base_addr.authority().map(|a| a.as_str()).unwrap_or(""))
        .path_and_query(format!(
            "/{}/{}/info/lfs/transfer/_basic/{}",
            repo_owner, repo_id, oid
        ))
        .build()
        .unwrap_or_else(|_| {
            error!(
                "Failed to build LFS basic transfer URL for repo {}/{} with oid: {}",
                repo_owner, repo_id, oid
            );
            format!(
                "{}/{}/{}/info/lfs/transfer/_basic/{}",
                base_addr, repo_owner, repo_id, oid
            )
            .parse::<Uri>()
            .unwrap_or(Uri::default())
        })
}

#[derive(Deserialize, Serialize, Debug)]
struct BatchRequestRef {
    name: String,
}

#[derive(Deserialize, Serialize, Debug)]
struct BatchRequestObjects {
    oid: String,
    size: u64,
}

#[derive(Deserialize, Serialize, Debug)]
struct BatchRequest {
    operation: String,
    transfers: Option<Vec<String>>,
    #[serde(rename = "ref")]
    ref_: Option<BatchRequestRef>,
    objects: Vec<BatchRequestObjects>,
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
struct BatchResponseObject {
    oid: String,
    size: u64,
    authenticated: bool,
    actions: HashMap<String, BatchResponseObjectAction>,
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
    debug!(
        "Received batch request for repo {}/{}: {:?}",
        repo_owner, repo_id, batch_request
    );
    match headers.get(ACCEPT) {
        Some(accept_header) if accept_header == LFS_JSON_MIME_TYPE => {}
        _ => {
            return (
                axum::http::StatusCode::BAD_REQUEST,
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

    // Process batch requests.
    println!(
        "Received batch request for repo {}/{} with operation: {}. Selected transfer: {}",
        repo_owner, repo_id, batch_request.operation, transfer
    );

    let response = BatchResponse {
        hash_algo: match batch_request.hash_algo {
            Some(algo) => Some(algo),
            None => Some("sha256".to_string()),
        },
        transfer: transfer,
        objects: Vec::from_iter(batch_request.objects.iter().map(|object| {
            let obj_act = BatchResponseObjectAction {
                href: format_lfs_basic_transfer_url(
                    &state.base_addr,
                    repo_owner.as_str(),
                    repo_id.as_str(),
                    &object.oid,
                )
                .to_string(),
                header: None,
                expires_in: Some(3600),
                expires_at: None,
            };

            BatchResponseObject {
                oid: object.oid.clone(),
                size: object.size,
                authenticated: true,
                actions: match batch_request.operation.as_str() {
                    "upload" => HashMap::from([
                        ("upload".into(), obj_act.clone()),
                        ("verify".into(), obj_act),
                    ]),
                    "download" => HashMap::from([("download".into(), obj_act)]),
                    _ => HashMap::default(),
                },
            }
        })),
    };

    return Response::builder()
        .status(axum::http::StatusCode::OK)
        .header(CONTENT_TYPE, LFS_JSON_MIME_TYPE)
        .body(serde_json::to_string(&response).unwrap().into())
        .unwrap();
}

async fn handle_upload_objects_basic(
    State(state): State<AppState>,
    Path((repo_owner, repo_id, oid)): Path<(String, String, String)>,
    body: Body,
) -> Response {
    println!(
        "Received basic upload request for repo {}/{} with oid: {}",
        repo_owner, repo_id, oid
    );

    // Write the data to the appropriate location in the data directory.
    let mut stream = body.into_data_stream();

    let p = std::path::Path::new(&state.lfs_dir)
        .join(&repo_owner)
        .join(&repo_id)
        .join(&oid);
    let parent_dir = p.parent().unwrap();
    match std::fs::create_dir_all(parent_dir) {
        Ok(_) => {}
        Err(e) => {
            eprintln!("Failed to create directories: {}", e);
            return Response::builder()
                .status(axum::http::StatusCode::INTERNAL_SERVER_ERROR)
                .body("Failed to create appropriate directories".into())
                .unwrap();
        }
    }
    match std::fs::File::create(p) {
        Ok(mut file) => {
            while let Some(chunk) = stream.next().await {
                match chunk {
                    Ok(bytes) => {
                        if let Err(e) = std::io::Write::write_all(&mut file, &bytes) {
                            eprintln!("Failed to write to file: {}", e);
                            return Response::builder()
                                .status(axum::http::StatusCode::INTERNAL_SERVER_ERROR)
                                .body("Failed to write to file".into())
                                .unwrap();
                        }
                    }
                    Err(e) => {
                        eprintln!("Failed to read chunk from body: {}", e);
                        return Response::builder()
                            .status(axum::http::StatusCode::INTERNAL_SERVER_ERROR)
                            .body("Failed to read chunk from body".into())
                            .unwrap();
                    }
                }
            }
        }
        Err(e) => {
            eprintln!("Failed to create file: {}", e);
            return Response::builder()
                .status(axum::http::StatusCode::INTERNAL_SERVER_ERROR)
                .body("Failed to create file".into())
                .unwrap();
        }
    }

    return Response::builder()
        .status(axum::http::StatusCode::OK)
        .body("".into())
        .unwrap();
}

async fn handle_download_objects_basic(
    State(state): State<AppState>,
    Path((repo_owner, repo_id, oid)): Path<(String, String, String)>,
) -> Response {
    println!(
        "Received download request for repo {}/{} with oid: {}",
        repo_owner, repo_id, oid
    );

    // Check if the object exists in the data directory.
    let obj_path = std::path::Path::new(&state.lfs_dir)
        .join(&repo_owner)
        .join(&repo_id)
        .join("")
        .join(&oid);

    let exists_res = std::fs::exists(&obj_path);
    if exists_res.is_err() {
        return Response::builder()
            .status(axum::http::StatusCode::INTERNAL_SERVER_ERROR)
            .body("Failed to check if object exists".into())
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
            eprintln!("Failed to open file: {}", e);
            return Response::builder()
                .status(axum::http::StatusCode::INTERNAL_SERVER_ERROR)
                .body("Failed to open file".into())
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
    Path((repo_owner, repo_id, oid)): Path<(String, String, String)>,
) -> Response {
    // Check if the object exists in the data directory.
    let obj_path = std::path::Path::new(&state.lfs_dir)
        .join(&repo_owner)
        .join(&repo_id)
        .join(&oid);

    let exists_res = std::fs::exists(&obj_path);
    if exists_res.is_err() {
        return Response::builder()
            .status(axum::http::StatusCode::INTERNAL_SERVER_ERROR)
            .body("Failed to check if object exists".into())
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
