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

use std::collections::HashMap;

use axum::{
    body::Body,
    extract::{DefaultBodyLimit, Path, Request, State},
    http::{HeaderMap, HeaderValue},
    middleware::Next,
    response::Response,
    routing::post,
};
use futures_util::stream::TryStreamExt;
use tokio::{
    io::{AsyncBufReadExt, AsyncWriteExt, BufReader},
    process::Command,
};
use tokio_util::io::{ReaderStream, StreamReader};
use tower::ServiceBuilder;
use tracing::{debug, error};

use crate::AppState;

pub mod info;

pub fn create_repository_router(state: AppState) -> axum::Router<AppState> {
    let dot_git_router = axum::Router::<AppState>::new()
        .nest("/info", info::create_info_router())
        .route("/git-upload-pack", post(handle_git_upload_pack_request))
        .route("/git-receive-pack", post(handle_git_receive_pack_request))
        .route_layer(
            ServiceBuilder::new()
                .layer(axum::middleware::from_fn_with_state(
                    state.clone(),
                    check_repository_is_dot_git,
                ))
                .layer(axum::middleware::from_fn_with_state(
                    state.clone(),
                    check_repository_exists,
                )),
        )
        .layer(DefaultBodyLimit::disable());
    // TODO: add the normal router, which will be used by web clients.
    axum::Router::<AppState>::new().merge(dot_git_router)
}

async fn check_repository_is_dot_git(
    Path(params): Path<HashMap<String, String>>,
    req: Request,
    next: Next,
) -> Response {
    let repo_id = params.get("repo_name").cloned().unwrap_or_default();
    if !repo_id.ends_with(".git") {
        return axum::response::Response::builder()
            .status(axum::http::StatusCode::NOT_FOUND)
            .body("Repository not found".into())
            .unwrap();
    }
    return next.run(req).await;
}

async fn check_repository_exists(
    State(state): State<AppState>,
    Path(params): Path<HashMap<String, String>>,
    req: Request,
    next: Next,
) -> Response {
    let repo_owner = params.get("repo_owner").cloned().unwrap_or_default();
    let repo_name = params
        .get("repo_name")
        .cloned()
        .unwrap_or_default()
        .strip_suffix(".git")
        .unwrap_or_default()
        .to_string();
    let repo_path = std::path::Path::new(&state.repositories_dir)
        .join(&repo_owner)
        .join(format!("{}.git", repo_name));
    if !repo_path.exists() || !repo_path.is_dir() {
        return axum::response::Response::builder()
            .status(axum::http::StatusCode::NOT_FOUND)
            .body("Repository not found".into())
            .unwrap();
    }
    return next.run(req).await;
}

async fn exec_git_rpc(
    action: &'static str,
    repo_owner: &str,
    repo_name: &str,
    state: &AppState,
    headers: &HeaderMap,
    body: Body,
) -> Response {
    tracing::info!(
        "Handling git {} request for repo: {}/{}",
        action,
        repo_owner,
        repo_name
    );
    let expected_content_type = format!("application/x-git-{}-request", action)
        .parse::<HeaderValue>()
        .unwrap();
    match headers.get(axum::http::header::CONTENT_TYPE) {
        Some(val) if val == &expected_content_type => {}
        _ => {
            return axum::response::Response::builder()
                .status(axum::http::StatusCode::BAD_REQUEST)
                .body(
                    format!(
                        "Invalid or missing Content-Type for git-{} request.",
                        action
                    )
                    .into(),
                )
                .unwrap();
        }
    }


    let repo_path = std::path::Path::new(&state.repositories_dir)
        .join(&repo_owner)
        .join(&repo_name);

    let mut cmd: Command = Command::new("git");
    cmd.arg(action)
        .arg("--stateless-rpc")
        .arg(&repo_path)
        .env("GIT_HTTP_EXPORT_ALL", "1")
        .env("GIT_DIR", &repo_path)
        .env("LC_ALL", "C")
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .kill_on_drop(true);

    if let Some(protocol) = headers.get("Git-Protocol") {
        if let Ok(val) = protocol.to_str() {
            cmd.env("GIT_PROTOCOL", val);
        }
    }

    let mut child = match cmd.spawn() {
        Ok(c) => c,
        Err(e) => {
            error!("Failed to spawn git upload-pack: {}", e);
            return axum::response::Response::builder()
                .status(axum::http::StatusCode::INTERNAL_SERVER_ERROR)
                .body("Internal server error.".into())
                .unwrap();
        }
    };
    let mut stdin = match child.stdin.take() {
        Some(stdin) => stdin,
        None => {
            error!("Failed to open stdin for git upload-pack");
            return axum::response::Response::builder()
                .status(axum::http::StatusCode::INTERNAL_SERVER_ERROR)
                .body("Internal server error.".into())
                .unwrap();
        }
    };
    let stdout = match child.stdout.take() {
        Some(stdout) => stdout,
        None => {
            error!("Failed to open stdout for git upload-pack");
            return axum::response::Response::builder()
                .status(axum::http::StatusCode::INTERNAL_SERVER_ERROR)
                .body("Internal server error.".into())
                .unwrap();
        }
    };
    let stderr = match child.stderr.take() {
        Some(stderr) => stderr,
        None => {
            error!("Failed to open stderr for git upload-pack");
            return axum::response::Response::builder()
                .status(axum::http::StatusCode::INTERNAL_SERVER_ERROR)
                .body("Internal server error.".into())
                .unwrap();
        }
    };

    tokio::spawn(async move {
        let body_stream = body.into_data_stream().map_err(|e| {
            error!("Failed to read request body: {}", e);
            std::io::Error::new(std::io::ErrorKind::Other, e)
        });
        let mut async_body_reader = StreamReader::new(body_stream);
        match tokio::io::copy(&mut async_body_reader, &mut stdin).await {
            Ok(bytes_written) => {
                if let Err(e) = stdin.flush().await {
                    debug!("Failed to flush git {} stdin: {}", action, e);
                }
                debug!("Wrote {} bytes to git {} stdin", bytes_written, action);
            }
            Err(e) => {
                error!("Failed to write to git {} stdin: {}", action, e);
            }
        }
        drop(stdin);
    });

    tokio::spawn(async move {
        let mut reader = BufReader::new(stderr);
        let mut buffer = Vec::new();
        loop {
            buffer.clear();
            match reader.read_until(b'\n', &mut buffer).await {
                Ok(0) => break, // EOF reached (git child process exited)
                Ok(_) => {
                    let trimmed = String::from_utf8_lossy(&buffer).trim_end().to_string();
                    if !trimmed.is_empty() {
                        error!("[git {} stderr] {}", action, trimmed);
                    }
                }
                Err(e) => {
                    error!("Error reading git {} stderr: {}", action, e);
                    break;
                }
            }
        }
    });

    tokio::spawn(async move {
        match child.wait().await {
            Ok(status) => {
                if !status.success() {
                    error!(
                        "git {} process exited with status: {}",
                        action,
                        status.code().unwrap_or(-1)
                    );
                }
            }
            Err(e) => {
                error!("Failed to wait for git {} process: {}", action, e);
            }
        }
    });

    let stdout_stream = ReaderStream::new(BufReader::new(stdout));
    let response_body = Body::from_stream(stdout_stream);
    let content_type = format!("application/x-git-{}-result", action);

    Response::builder()
        .status(axum::http::StatusCode::OK)
        .header(axum::http::header::CONTENT_TYPE, content_type)
        .body(response_body)
        .unwrap()
}

async fn handle_git_upload_pack_request(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path((repo_owner, repo_id)): Path<(String, String)>,
    body: Body,
) -> axum::response::Response {
    exec_git_rpc("upload-pack", &repo_owner, &repo_id, &state, &headers, body).await
}

async fn handle_git_receive_pack_request(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path((repo_owner, repo_id)): Path<(String, String)>,
    body: Body,
) -> axum::response::Response {
    exec_git_rpc(
        "receive-pack",
        &repo_owner,
        &repo_id,
        &state,
        &headers,
        body,
    )
    .await
}
