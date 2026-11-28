use std::net::SocketAddr;

use axum_server::tls_rustls::RustlsConfig;
use media_calendar_manager::build_router;
use sqlx::postgres::PgPoolOptions;

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    dotenvy::dotenv().ok();
    tracing_subscriber::fmt::init();

    let database_url = std::env::var("DATABASE_URL").expect("DATABASE_URL must be set");

    let pool = PgPoolOptions::new()
        .max_connections(5)
        .connect(&database_url)
        .await?;

    sqlx::migrate!().run(&pool).await?;

    let tls_paths = std::env::var("TLS_CERT_PATH")
        .ok()
        .zip(std::env::var("TLS_KEY_PATH").ok());

    let app = build_router(pool, tls_paths.is_some()).await?;

    // PORT lets multiple instances (e.g. a prod and a dev deployment) share a
    // host without colliding; it defaults to the conventional port for
    // whichever mode is active so a bare `cargo run` still just works.
    let default_port: u16 = if tls_paths.is_some() { 443 } else { 3000 };
    let port: u16 = std::env::var("PORT")
        .ok()
        .and_then(|p| p.parse().ok())
        .unwrap_or(default_port);

    match tls_paths {
        Some((cert_path, key_path)) => {
            let config = RustlsConfig::from_pem_file(cert_path, key_path).await?;
            let addr = SocketAddr::from(([0, 0, 0, 0], port));
            tracing::info!("listening on {addr} (TLS)");
            axum_server::bind_rustls(addr, config)
                .serve(app.into_make_service())
                .await?;
        }
        None => {
            let addr = SocketAddr::from(([0, 0, 0, 0], port));
            let listener = tokio::net::TcpListener::bind(addr).await?;
            tracing::info!("listening on {}", listener.local_addr()?);
            axum::serve(listener, app).await?;
        }
    }

    Ok(())
}
