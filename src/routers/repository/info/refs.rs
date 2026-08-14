use axum::{
    body::Body,
    extract::{Path, Query, State},
    http::header::{CACHE_CONTROL, CONTENT_TYPE},
    response::Response,
};
use tracing::info;
use serde::Deserialize;

use crate::AppState;

pub fn create_refs_router() -> axum::Router<AppState> {
    axum::Router::<AppState>::new().route(
        "/",
        axum::routing::get(handle_git_advertisement_request),
    )
}

#[derive(Deserialize, Debug)]
struct SmartGitServerParams {
    pub service: String,
}

async fn handle_git_advertisement_request(
    State(state): State<AppState>,
    Path((repo_owner, repo_id)): Path<(String, String)>,
    Query(params): Query<SmartGitServerParams>,
) -> Response {
    info!(
        "Handling git advertisement request for repo: {}/{} with service: {}",
        repo_owner, repo_id, params.service
    );
    if params.service == "git-upload-pack" || params.service == "git-receive-pack" {
        // Handle git-upload-pack by requesting from the actual git executable.
        // The service is filtered so there is no danger for using the params.service directly.
        // Exec should be like this: `git upload-pack|receive-pack --stateless-rpc --advertise-refs <repo_abs_path>`
        let exec = std::process::Command::new("git")
            .arg(
                params
                    .service
                    .clone()
                    .strip_prefix("git-")
                    .expect("cutting the git- prefix failed."),
            )
            .arg("--stateless-rpc")
            .arg("--advertise-refs")
            .arg(
                std::path::Path::new(&state.repositories_dir)
                    .join(&repo_owner)
                    .join(&repo_id),
            )
            .output();
        // TODO: This could block the server. This should be a tokio command.
        let output = match exec {
            Ok(output) => output,
            Err(e) => {
                eprintln!("Failed to execute git upload-pack: {}", e);
                return Response::builder()
                    .status(axum::http::StatusCode::INTERNAL_SERVER_ERROR)
                    .body("Failed to execute git upload-pack".into())
                    .unwrap();
            }
        };
        let mut response_bytes = Vec::new();
        let service_line = format!("# service={}\n", params.service);
        let pkt_len = service_line.len() + 4; // 4 for the length prefix
        response_bytes.extend_from_slice(format!("{:04x}", pkt_len).as_bytes());
        response_bytes.extend_from_slice(service_line.as_bytes());
        response_bytes.extend_from_slice(b"0000");

        response_bytes.extend_from_slice(&output.stdout);

        return Response::builder()
            .status(axum::http::StatusCode::OK)
            .header(
                CONTENT_TYPE,
                format!("application/x-{}-advertisement", params.service),
            )
            .header(CACHE_CONTROL, "no-cache")
            .body(Body::from(response_bytes))
            .unwrap();
    }
    return Response::builder()
        .status(axum::http::StatusCode::FORBIDDEN)
        .body("Unsupported service".into())
        .unwrap();
}
