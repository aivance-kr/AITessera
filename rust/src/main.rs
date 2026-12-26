//! AITessera (Rust) — PHP 구현과 동일한 API 계약을 갖는 Axum + SQLx 서버.
//!
//! 같은 MySQL·Redis·`.env` 를 그대로 사용하므로 PHP 서버와 나란히 띄워 성능을 비교하고,
//! 웹서버 프록시 대상만 바꿔 교체할 수 있다.

mod config;
mod demo;
mod domain;
mod error;
mod http;
mod infra;
mod jwt;
mod php;
mod repo;
mod response;
mod service;
mod site;
mod state;

use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use anyhow::Context;
use axum::extract::Request;
use axum::serve::ListenerExt;
use axum::ServiceExt;
use sqlx::mysql::{MySqlConnectOptions, MySqlPoolOptions};
use tower::Layer;
use tower_http::normalize_path::NormalizePathLayer;

use crate::config::Config;
use crate::infra::{Queue, RateLimiter};
use crate::state::AppState;

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    // .env 는 현재 디렉터리부터 상위로 탐색한다 (rust/ 에서 실행해도 저장소 루트 .env 사용)
    let env_path = dotenvy::dotenv().ok();
    let base_dir = env_path
        .as_ref()
        .and_then(|p| p.parent().map(PathBuf::from))
        .unwrap_or_else(|| std::env::current_dir().unwrap_or_default());

    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| "info,sqlx=warn".into()),
        )
        .init();

    let config = Config::from_env(&base_dir)?;
    error::APP_DEBUG.set(config.app_debug).ok();

    // 세션 타임존·sql_mode 는 서버 기본값을 유지한다 (PHP PDO 와 동일 — sqlx 기본 '+00:00' 강제 해제)
    let connect = MySqlConnectOptions::new()
        .host(&config.db_host)
        .port(config.db_port)
        .database(&config.db_name)
        .username(&config.db_user)
        .password(&config.db_pass)
        .charset("utf8mb4")
        .timezone(None)
        .pipes_as_concat(false)
        .statement_cache_capacity(256);
    let db = MySqlPoolOptions::new()
        .max_connections(config.db_pool_max)
        .min_connections(1)
        .acquire_timeout(Duration::from_secs(5))
        // sqlx 기본값은 풀에서 연결을 꺼낼 때마다 PING 왕복을 한 번 더 한다 — 쿼리 1개짜리 요청에서
        // DB 왕복이 2배가 된다. 끊긴 연결은 idle_timeout·max_lifetime 으로 MySQL wait_timeout(기본 8시간)
        // 전에 정리되고, 그래도 끊겨 있으면 해당 쿼리가 오류로 끝난다(PHP PDO 와 같은 동작).
        .test_before_acquire(false)
        .idle_timeout(Duration::from_secs(300))
        .max_lifetime(Duration::from_secs(1800))
        .connect_lazy_with(connect);

    let (queue, limiter) = if config.is_testing() {
        (
            Queue::Memory(Default::default()),
            RateLimiter::Memory(Default::default()),
        )
    } else {
        let client = redis::Client::open(format!(
            "redis://{}:{}/",
            config.redis_host, config.redis_port
        ))?;
        let conn = redis::aio::ConnectionManager::new(client)
            .await
            .context("Redis 연결에 실패했습니다.")?;
        (Queue::Redis(conn.clone()), RateLimiter::redis(conn))
    };

    let jwt = jwt::JwtService::new(&config)?;
    let bind = config.bind_addr.clone();
    let site = site::SitePages::new(&config.app_base_url, config.demo_mode);
    let state = Arc::new(AppState {
        site,
        config,
        db,
        jwt,
        queue,
        limiter,
    });

    // 끝 슬래시 정규화는 라우팅 전에 적용되도록 Router 바깥에 둔다
    let app = NormalizePathLayer::trim_trailing_slash().layer(http::router(state));

    // TCP_NODELAY — 작은 JSON 응답이 Nagle 지연(지연 ACK 와 맞물려 최대 수십 ms)에 묶이지 않게 한다
    let listener = tokio::net::TcpListener::bind(&bind).await?.tap_io(|tcp| {
        if let Err(err) = tcp.set_nodelay(true) {
            tracing::trace!("TCP_NODELAY 설정 실패: {err:#}");
        }
    });
    tracing::info!("AITessera (rust) listening on http://{bind}");
    axum::serve(
        listener,
        ServiceExt::<Request>::into_make_service_with_connect_info::<SocketAddr>(app),
    )
    .with_graceful_shutdown(async {
        let _ = tokio::signal::ctrl_c().await;
    })
    .await?;
    Ok(())
}
