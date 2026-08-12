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
use log::info;

mod repository;
mod database;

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
    #[arg(short, long, default_value_t = get_default_data_dir(), help="The directory to store LFS data")]
    data_dir: String,
}

#[derive(Clone)]
struct AppState {
    data_dir: String,
    is_secure: bool,
    base_addr: Option<axum::http::Uri>,
}

impl Default for AppState {
    fn default() -> Self {
        AppState {
            data_dir: get_default_data_dir(),
            is_secure: false,
            base_addr: None,
        }
    }
}

#[cfg(windows)]
fn get_default_data_dir() -> String {
    let appdata = std::env::var("APPDATA").unwrap_or_else(|_| ".".to_string());
    std::path::Path::new(&appdata)
        .join("edvar-lfs")
        .join("data")
        .to_str()
        .unwrap()
        .to_string()
}

#[cfg(unix)]
fn get_default_data_dir() -> String {
    "/var/lib/edvar-lfs/data".into();
}

#[tokio::main]
async fn main() {
    env_logger::init();
    let args = Args::parse();
    // Check permissions for writing to the data_dir
    let data_dir = Path::new(&args.data_dir);
    std::fs::create_dir_all(&data_dir).expect("Failed to create data directory");
    if !data_dir.writable() || !data_dir.readable() || !data_dir.is_dir() || !data_dir.executable()
    {
        eprintln!(
            "Error: The data directory '{}' is not writable, readable, executable or directory. Please check the permissions and if it is a directory.",
            args.data_dir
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
        data_dir: args.data_dir.clone(),
        is_secure: tls_config.is_some(),
        base_addr: Some(base_addr),
    };

    let addr = SocketAddr::new(
        args.address.parse::<IpAddr>().expect("Invalid address"),
        args.port,
    );

    let app = axum::Router::<AppState>::new()
        .nest("/{repo_owner}/{repo_id}", repo_base_router::create_repo_router())
        .with_state(shared_data);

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
