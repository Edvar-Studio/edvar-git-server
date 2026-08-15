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

use std::{
    net::{IpAddr, SocketAddr},
    path::Path,
};

use axum::http::Uri;
use faccess::PathExt;

use axum_server::tls_rustls::RustlsConfig;
use clap::Parser;
use tower_http::{decompression::RequestDecompressionLayer, trace::TraceLayer};
use tracing::{error, info};
use tracing_subscriber::{layer::SubscriberExt, util::SubscriberInitExt};

use crate::routers::create_main_router;

// mod database;
mod routers;

/// Edvar Git Server - A simple Git server
#[derive(Debug, Parser)]
#[command(version, about, long_about = None, author = "Edvar Studio <connect@edvarstudio.com>")]
struct Args {
    #[arg(short, long, default_value_t="127.0.0.1".into(), help="The address to bind the server to")]
    address: String,
    #[arg(
        short,
        long,
        default_value_t = 8080,
        help = "The port to bind the server to"
    )]
    port: u16,
    #[arg(short, long, default_value_t = "".into(), help="The path to the certificate file")]
    cert_file: String,
    #[arg(short, long, default_value_t = "".into(), help="The path to the private key file")]
    key_file: String,
    #[arg(short, long, default_value_t = get_default_repositories_dir(), help="The directory to store repository data")]
    repositories_dir: String,
    #[arg(short, long, default_value_t = get_default_lfs_dir(), help="The directory to store LFS data")]
    lfs_dir: String,
    #[arg(
        short,
        long,
        default_value_t = false,
        help = "Enable tracing of http requests"
    )]
    trace: bool,
}

#[derive(Clone)]
struct AppState {
    repositories_dir: String,
    lfs_dir: String,
    base_addr: axum::http::Uri,
}

impl Default for AppState {
    fn default() -> Self {
        AppState {
            repositories_dir: get_default_repositories_dir(),
            lfs_dir: get_default_lfs_dir(),
            base_addr: axum::http::Uri::from_static("http://localhost:8080"),
        }
    }
}

#[cfg(windows)]
fn get_default_repositories_dir() -> String {
    let appdata = std::env::var("APPDATA").unwrap_or_else(|_| ".".to_string());
    std::path::Path::new(&appdata)
        .join("edvar-git-server")
        .join("repositories")
        .to_str()
        .unwrap()
        .to_string()
}

#[cfg(unix)]
fn get_default_repositories_dir() -> String {
    "/var/lib/edvar-git-server/repositories".into()
}

#[cfg(windows)]
fn get_default_lfs_dir() -> String {
    let appdata = std::env::var("APPDATA").unwrap_or_else(|_| ".".to_string());
    std::path::Path::new(&appdata)
        .join("edvar-git-server")
        .join("lfs-storage")
        .to_str()
        .unwrap()
        .to_string()
}

#[cfg(unix)]
fn get_default_lfs_dir() -> String {
    "/var/lib/edvar-git-server/lfs-storage".into()
}

#[tokio::main]
async fn main() {
    let args = Args::parse();
    // Check permissions for writing to the data_dir
    let repositories_dir = Path::new(&args.repositories_dir);
    std::fs::create_dir_all(&repositories_dir).expect("Failed to create repositories directory");
    if !repositories_dir.writable()
        || !repositories_dir.readable()
        || !repositories_dir.is_dir()
        || !repositories_dir.executable()
    {
        error!(
            "Error: The repositories directory '{}' is not writable, readable, executable or directory. Please check the permissions and if it is a directory.",
            args.repositories_dir
        );
        std::process::exit(1);
    }

    info!("Tracing of http requests is enabled.");
    tracing_subscriber::registry()
        .with(tracing_subscriber::fmt::layer())
        .with(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or("edvar-git-server=debug,tower_http=debug".into()),
        )
        .init();

    let lfs_dir = Path::new(&args.lfs_dir);
    std::fs::create_dir_all(&lfs_dir).expect("Failed to create LFS directory");
    if !lfs_dir.writable() || !lfs_dir.readable() || !lfs_dir.is_dir() || !lfs_dir.executable() {
        error!(
            "Error: The LFS directory '{}' is not writable, readable, executable or directory. Please check the permissions and if it is a directory.",
            args.lfs_dir
        );
        std::process::exit(1);
    }

    let cert_file = args.cert_file;
    let key_file = args.key_file;

    let tls_config = if cert_file.is_empty() || key_file.is_empty() {
        None
    } else {
        RustlsConfig::from_pem_file(cert_file.clone(), key_file.clone())
            .await
            .ok()
    };

    let scheme = match tls_config {
        None => "http",
        Some(_) => "https",
    };

    let base_addr: Uri = {
        let as_str = format!("{}://{}:{}", scheme, args.address, args.port);
        as_str.parse::<Uri>().expect(
            format!(
                "Expected a valid base addr url ( {} ) to be constructed from {}, {}, {}",
                as_str, scheme, args.address, args.port
            )
            .as_str(),
        )
    };

    let shared_data = AppState {
        repositories_dir: args.repositories_dir.clone(),
        lfs_dir: args.lfs_dir.clone(),
        base_addr: base_addr,
    };

    let addr = SocketAddr::new(
        args.address.parse::<IpAddr>().expect("Invalid address"),
        args.port,
    );

    let mut app = create_main_router(shared_data.clone())
        .with_state(shared_data)
        .layer(RequestDecompressionLayer::new());
    if args.trace {
        app = app.layer(TraceLayer::new_for_http());
    }

    info!("Listening on {}://{}/", scheme, addr);

    let _server = if cert_file.is_empty() || key_file.is_empty() {
        axum_server::bind(addr)
            .serve(app.into_make_service())
            .await
            .unwrap()
    } else {
        axum_server::bind_rustls(addr, tls_config.unwrap())
            .serve(app.into_make_service())
            .await
            .unwrap()
    };
}
