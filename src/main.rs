use std::{net::SocketAddr, process::ExitCode};

use axum_server::tls_rustls::RustlsConfig;
use media_calendar_manager::{
    bootstrap::{bootstrap_admin, reset_two_factor},
    build_router,
    client::TrustedProxies,
    google, passkeys, two_factor, Config,
};
use std::str::FromStr;

use sqlx::{
    postgres::{PgConnectOptions, PgPoolOptions},
    PgPool,
};

const USAGE: &str = "usage: media-calendar-manager [bootstrap-admin | reset-two-factor LOGIN]

  (no command)      run the web server
  bootstrap-admin   give the first admin a one-time password, shown here once
  reset-two-factor LOGIN
                    forget someone's two-factor sign-in, for an admin who lost their phone when
                    no other admin can reset it";

#[tokio::main]
async fn main() -> ExitCode {
    dotenvy::dotenv().ok();
    tracing_subscriber::fmt::init();

    let command = std::env::args().nth(1);
    let result = match command.as_deref() {
        None => serve().await,
        Some("bootstrap-admin") => bootstrap().await,
        Some("reset-two-factor") => match std::env::args().nth(2) {
            Some(login_name) => reset(&login_name).await,
            None => {
                eprintln!("{USAGE}");
                return ExitCode::from(2);
            }
        },
        Some(_) => {
            eprintln!("{USAGE}");
            return ExitCode::from(2);
        }
    };

    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            eprintln!("error: {err}");
            ExitCode::FAILURE
        }
    }
}

async fn connect() -> Result<PgPool, Box<dyn std::error::Error>> {
    let database_url = std::env::var("DATABASE_URL").map_err(|_| "DATABASE_URL must be set")?;
    // JIT compiling is for long reports. Every query here is a page load, and compiling the
    // release-time views' expressions took longer than running them (0.5 s on the problems
    // report), so it is off for the app's connections.
    let options = PgConnectOptions::from_str(&database_url)?.options([("jit", "off")]);
    let pool = PgPoolOptions::new()
        // One of these waits for changes to send to Google, when that is set up.
        .max_connections(6)
        .connect_with(options)
        .await?;
    sqlx::migrate!().run(&pool).await?;
    Ok(pool)
}

async fn bootstrap() -> Result<(), Box<dyn std::error::Error>> {
    let pool = connect().await?;
    let password = bootstrap_admin(&pool).await?;
    // Printed to this terminal only; never logged.
    println!(
        "Sign in as 'admin' with this one-time password, then choose your own:\n\n    {password}\n"
    );
    Ok(())
}

async fn reset(login_name: &str) -> Result<(), Box<dyn std::error::Error>> {
    let pool = connect().await?;
    reset_two_factor(&pool, login_name).await?;
    println!("Two-factor sign-in is off for '{login_name}'. Their password still works; an admin sets it up again at the next sign-in.");
    Ok(())
}

async fn serve() -> Result<(), Box<dyn std::error::Error>> {
    // Settings that can't be read stop the start, so it isn't found out weeks later.
    let two_factor_key = two_factor::Key::from_env()?;
    let passkeys = passkeys::Site::from_env()?;
    let trusted_proxies = TrustedProxies::from_env()?;
    let google = google::Google::from_env()?;
    let pool = connect().await?;

    let tls_paths = std::env::var("TLS_CERT_PATH")
        .ok()
        .zip(std::env::var("TLS_KEY_PATH").ok());

    media_calendar_manager::found_files::scan_every_hour(pool.clone());
    if let Some(google) = &google {
        google::keep_in_step(pool.clone(), google.clone());
    }
    let app = build_router(
        pool,
        Config {
            tls: tls_paths.is_some(),
            google,
            two_factor_key,
            passkeys,
            trusted_proxies,
        },
    )
    .await?;
    // Connection info gives the audit log each request's IP address.
    let service = app.into_make_service_with_connect_info::<SocketAddr>();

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
                .serve(service)
                .await?;
        }
        None => {
            let addr = SocketAddr::from(([0, 0, 0, 0], port));
            let listener = tokio::net::TcpListener::bind(addr).await?;
            tracing::info!("listening on {}", listener.local_addr()?);
            axum::serve(listener, service).await?;
        }
    }

    Ok(())
}
