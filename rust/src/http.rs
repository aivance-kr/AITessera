//! 라우팅·미들웨어·핸들러 (PHP `config/routes.php` + `src/Middleware` + `src/Controller`).
//!
//! 미들웨어 순서는 PHP 파이프라인과 같다:
//! `ErrorHandler(panic) → TrailingSlash → Cors → RateLimit → JwtAuth → (RoleGuard) → RouteDispatch`.
//! 공개/보호 구분도 라우트 매칭 전에 (method, path) 정확 일치로 판정하므로,
//! 토큰 없이 존재하지 않는 경로를 호출하면 404 가 아니라 401 이 되는 점까지 같다.

use std::borrow::Cow;
use std::net::{IpAddr, Ipv4Addr, SocketAddr};

use axum::body::{Body, Bytes};
use axum::extract::{ConnectInfo, FromRequest, Path, RawQuery, Request, State};
use axum::http::{header, HeaderMap, HeaderValue, Method, StatusCode};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Extension, Router};
use serde_json::{json, Map, Value};
use tower_http::catch_panic::CatchPanicLayer;

use crate::demo;
use crate::domain::{
    Affiliation, CreateOperatorRequest, LogRequest, LoginRequest, RegisterRequest, UpdateMeRequest,
    UpdateUserRequest, UserListQuery, UserRole,
};
use crate::error::{error_response, AppError, AppResult, ThrownError};
use crate::jwt::AuthContext;
use crate::php::{self, Input};
use crate::response::{json_bytes, no_content, ok, success, success_with_meta};
use crate::service::{self, LoginContext, TokenPair};
use crate::state::SharedState;

const OPENAPI_JSON: &str = include_str!("../static/openapi.json");

/// 고정 응답 본문 — 요청마다 직렬화하지 않고 정적 바이트를 그대로 보낸다
const HEALTH_BODY: &[u8] =
    br#"{"status":"success","data":{"service":"AITessera","version":"1.0.0","status":"ok"}}"#;
const LOG_ACCEPTED_BODY: &[u8] = br#"{"status":"success","data":{"accepted":true}}"#;

/// 인증 없이 접근 가능한 (method, path) — PHP JwtAuthMiddleware::PUBLIC_ROUTES
const PUBLIC_ROUTES: [(&str, &str); 12] = [
    ("GET", "/health"),
    ("POST", "/api/v1/tokens"),
    ("POST", "/api/v1/tokens/refresh"),
    ("DELETE", "/api/v1/tokens"),
    ("POST", "/api/v1/users"),
    ("POST", "/api/v1/users/verify"),
    ("POST", "/api/v1/users/verify/resend"),
    ("POST", "/api/v1/logs"),
    ("GET", "/api/docs"),
    ("GET", "/api/v1/openapi.json"),
    ("GET", "/.well-known/jwks.json"),
    ("GET", "/api/v1/jwks.json"),
];

/// 엄격한 레이트 리밋 대상 — PHP RateLimitMiddleware::SENSITIVE_ROUTES
const SENSITIVE_ROUTES: [(&str, &str); 5] = [
    ("POST", "/api/v1/tokens"),
    ("POST", "/api/v1/tokens/refresh"),
    ("POST", "/api/v1/users"),
    ("POST", "/api/v1/users/verify"),
    ("POST", "/api/v1/users/verify/resend"),
];

pub fn router(state: SharedState) -> Router {
    let demo_mode = state.config.demo_mode;
    // 데모에서는 핸들러 자체를 바꿔, 경로 표기를 달리해도 원래 기능에 닿지 않게 한다
    let (register, verify, resend, logs) = if demo_mode {
        (
            post(demo_blocked),
            post(demo_blocked),
            post(demo_blocked),
            post(demo_blocked),
        )
    } else {
        (
            post(user_register),
            post(user_verify),
            post(user_resend),
            post(log_store),
        )
    };
    let mut routes = Router::new();
    if demo_mode {
        routes = routes.route(demo::READY_PATH, get(demo_ready));
        for asset in &demo::ASSETS {
            routes = routes.route(
                asset.path,
                get(move || async move {
                    raw_response(asset.body, asset.content_type, "public, max-age=3600")
                }),
            );
        }
    }
    routes
        .route("/health", get(health))
        .route("/", get(landing))
        .route("/robots.txt", get(robots_txt))
        .route("/sitemap.xml", get(sitemap_xml))
        .route("/llms.txt", get(llms_txt))
        .route("/app", get(web_app))
        .route("/app/{*path}", get(web_app))
        .route("/api/docs", get(docs_ui))
        .route("/api/v1/openapi.json", get(docs_spec))
        .route("/.well-known/jwks.json", get(jwks))
        .route("/api/v1/jwks.json", get(jwks))
        .route("/api/v1/tokens", post(token_issue).delete(token_revoke))
        .route("/api/v1/tokens/refresh", post(token_refresh))
        .route("/api/v1/users", register.get(admin_index))
        .route("/api/v1/users/verify", verify)
        .route("/api/v1/users/verify/resend", resend)
        .route("/api/v1/users/{id}", get(admin_show).patch(admin_update))
        .route("/api/v1/logs", logs)
        .route(
            "/api/v1/me",
            get(me_show).patch(me_update).delete(me_destroy),
        )
        .route("/api/v1/operators", post(operator_create))
        .fallback(|| async { AppError::not_found() })
        // 안쪽 → 바깥쪽 순으로 적용된다 (마지막 layer 가 가장 바깥)
        .layer(middleware::from_fn(method_not_allowed))
        .layer(middleware::from_fn_with_state(state.clone(), jwt_auth))
        .layer(middleware::from_fn_with_state(state.clone(), rate_limit))
        .layer(middleware::from_fn(cors))
        // 가장 바깥 — panic → 500 INTERNAL_ERROR (PHP ErrorHandler 의 Throwable 분기)
        .layer(CatchPanicLayer::custom(
            |_: Box<dyn std::any::Any + Send + 'static>| {
                let mut res = error_response(
                    "INTERNAL_ERROR",
                    crate::error::INTERNAL_MESSAGE,
                    StatusCode::INTERNAL_SERVER_ERROR,
                );
                res.extensions_mut().insert(ThrownError);
                res
            },
        ))
        .layer(axum::extract::DefaultBodyLimit::max(8 * 1024 * 1024))
        .with_state(state)
}

// ───────────────────────────── 미들웨어 ─────────────────────────────

/// CorsMiddleware — 프리플라이트는 즉시 204, 정상 응답에만 CORS 헤더 부착
async fn cors(req: Request, next: Next) -> Response {
    let mut res = if req.method() == Method::OPTIONS {
        no_content()
    } else {
        let res = next.run(req).await;
        // PHP 에서는 예외가 Cors 를 통과해 ErrorHandler 에서 응답이 만들어지므로 헤더가 없다
        if res.extensions().get::<ThrownError>().is_some() {
            return res;
        }
        res
    };
    let h = res.headers_mut();
    h.insert("access-control-allow-origin", HeaderValue::from_static("*"));
    h.insert(
        "access-control-allow-methods",
        HeaderValue::from_static("GET, POST, PUT, PATCH, DELETE, OPTIONS"),
    );
    h.insert(
        "access-control-allow-headers",
        HeaderValue::from_static("Authorization, Content-Type"),
    );
    h.insert("access-control-max-age", HeaderValue::from_static("86400"));
    res
}

/// RateLimitMiddleware — IP 별 sliding window (인증 계열 엄격 / 일반 API)
async fn rate_limit(State(state): State<SharedState>, req: Request, next: Next) -> Response {
    // 경로·메서드는 빌려서 비교만 한다 (요청마다 String 복사 없음)
    let path = req.uri().path();
    let demo_mode = state.config.demo_mode;
    if path == "/health"
        || (req.method() == Method::GET
            && (is_static_page(path) || (demo_mode && demo::is_asset(path))))
    {
        return next.run(req).await;
    }
    let method = req.method().as_str();
    let sensitive = SENSITIVE_ROUTES
        .iter()
        .any(|(m, p)| *m == method && *p == path);
    let (id, limit) = if sensitive {
        ("auth", state.config.rate_limit_auth)
    } else {
        ("api", state.config.rate_limit_api)
    };
    let ip = client_ip(&req, demo_mode);
    match state.limiter.consume(id, ip, limit).await {
        Ok(None) => next.run(req).await,
        Ok(Some(retry_after)) => {
            let mut res = error_response(
                "RATE_LIMITED",
                "요청이 너무 많습니다. 잠시 후 다시 시도해 주세요.",
                StatusCode::TOO_MANY_REQUESTS,
            );
            if let Ok(v) = HeaderValue::from_str(&retry_after.to_string()) {
                res.headers_mut().insert(header::RETRY_AFTER, v);
            }
            res
        }
        Err(e) => e.into_response(),
    }
}

/// JwtAuthMiddleware — 공개 경로 외에는 Bearer 토큰 검증 후 인증 정보를 요청에 싣는다
async fn jwt_auth(State(state): State<SharedState>, mut req: Request, next: Next) -> Response {
    let method = req.method().as_str();
    let path = req.uri().path();
    if PUBLIC_ROUTES
        .iter()
        .any(|(m, p)| *m == method && *p == path)
        || (method == "GET"
            && (is_static_page(path)
                || (state.config.demo_mode && (path == demo::READY_PATH || demo::is_asset(path)))))
    {
        return next.run(req).await;
    }
    let header_line = header_line(req.headers(), header::AUTHORIZATION);
    match state.jwt.authenticate(&header_line) {
        Ok(auth) => {
            req.extensions_mut().insert(auth);
            next.run(req).await
        }
        Err(e) => e.into_response(),
    }
}

/// 라우트 매칭 실패의 표준화 — axum 기본 405(빈 본문)를 METHOD_NOT_ALLOWED 로 바꾸고,
/// FastRoute `{id:\d+}` 처럼 숫자가 아닌 회원 ID 경로는 404 로 처리한다.
async fn method_not_allowed(req: Request, next: Next) -> Response {
    let non_digit_user_path = req
        .uri()
        .path()
        .strip_prefix("/api/v1/users/")
        .is_some_and(|rest| !rest.contains('/') && !is_digits(rest) && rest != "verify");
    let res = next.run(req).await;
    if res.status() == StatusCode::METHOD_NOT_ALLOWED
        && res.extensions().get::<ThrownError>().is_none()
    {
        return if non_digit_user_path {
            AppError::not_found().into_response()
        } else {
            AppError::method_not_allowed().into_response()
        };
    }
    res
}

/// 회원 사이트 정적 HTML 경로
fn is_app_path(path: &str) -> bool {
    path == "/app" || path.starts_with("/app/")
}

/// 공개 정적 페이지 (소개 페이지·크롤러 파일·회원 사이트) — 인증·레이트 리밋 대상이 아니다
fn is_static_page(path: &str) -> bool {
    matches!(path, "/" | "/robots.txt" | "/sitemap.xml" | "/llms.txt") || is_app_path(path)
}

fn is_digits(s: &str) -> bool {
    !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit())
}

const X_FORWARDED_FOR: &str = "x-forwarded-for";

/// 레이트 리밋 키·로그인 이벤트에 쓰는 클라이언트 IP.
/// 문자열로 바꾸지 않고 `IpAddr` 그대로 넘긴다 — 키 조립 시 한 번만 포맷된다.
fn client_ip(req: &Request, demo_mode: bool) -> IpAddr {
    let peer = req
        .extensions()
        .get::<ConnectInfo<SocketAddr>>()
        .map(|ConnectInfo(addr)| addr.ip());
    visitor_ip(demo_mode, peer, req.headers())
}

/// 데모에서는 소켓 상대가 항상 컨테이너 게이트웨이라, 데모 프록시가 넘긴 값을 먼저 본다
fn visitor_ip(demo_mode: bool, peer: Option<IpAddr>, headers: &HeaderMap) -> IpAddr {
    demo_mode
        .then(|| demo::client_ip(headers))
        .flatten()
        .unwrap_or_else(|| resolve_client_ip(peer, headers))
}

/// 운영에서는 같은 서버의 Apache(mod_proxy)가 앞에 있어 소켓 상대가 항상 루프백이다.
/// 그래서 상대가 루프백일 때만 `X-Forwarded-For` 의 **마지막 값**을 신뢰한다 —
/// Apache 는 실제 접속 IP 를 헤더 끝에 덧붙이므로 마지막 값은 클라이언트가 위조할 수 없고,
/// 앞쪽 값은 클라이언트가 보낸 것일 수 있다. 그 밖의 경우는 소켓 주소(PHP 의 REMOTE_ADDR)를 쓴다.
fn resolve_client_ip(peer: Option<IpAddr>, headers: &HeaderMap) -> IpAddr {
    let Some(peer) = peer else {
        return IpAddr::V4(Ipv4Addr::UNSPECIFIED);
    };
    if !peer.is_loopback() {
        return peer;
    }
    headers
        .get_all(X_FORWARDED_FOR)
        .iter()
        .next_back()
        .and_then(|v| v.to_str().ok())
        .and_then(|line| line.rsplit(',').next())
        .and_then(|last| last.trim().parse::<IpAddr>().ok())
        .unwrap_or(peer)
}

/// PSR-7 `getHeaderLine()` — 같은 이름의 헤더를 ", " 로 결합.
/// 헤더가 1개(대부분)면 할당 없이 빌린 문자열을 돌려준다.
fn header_line(headers: &HeaderMap, name: header::HeaderName) -> Cow<'_, str> {
    let mut values = headers.get_all(name).iter().filter_map(|v| v.to_str().ok());
    let Some(first) = values.next() else {
        return Cow::Borrowed("");
    };
    match values.next() {
        None => Cow::Borrowed(first),
        Some(second) => {
            let mut joined = format!("{first}, {second}");
            for v in values {
                joined.push_str(", ");
                joined.push_str(v);
            }
            Cow::Owned(joined)
        }
    }
}

/// RoleGuardMiddleware (#[RequireRole(Operator)]) — 토큰의 회원구분으로 판정
fn require_operator(auth: &AuthContext) -> AppResult<()> {
    if auth.role == UserRole::Operator {
        Ok(())
    } else {
        Err(AppError::forbidden())
    }
}

// ───────────────────────────── 요청 본문 ─────────────────────────────

/// BaseController::jsonInput — POST 폼(urlencoded)은 폼 필드, 그 외는 JSON 본문.
/// 디코드 실패·비배열 JSON 은 빈 배열로 취급한다.
pub struct JsonInput(pub Input);

impl<S: Send + Sync> FromRequest<S> for JsonInput {
    type Rejection = Response;

    async fn from_request(req: Request, state: &S) -> Result<Self, Self::Rejection> {
        let is_post = req.method() == Method::POST;
        // 본문 소비 전에 Content-Type 종류만 판정해 둔다 (소문자 변환 할당 없이 비교)
        let (is_form, is_multipart) = {
            let content_type = header_line(req.headers(), header::CONTENT_TYPE);
            let base_type = content_type.split(';').next().unwrap_or("").trim();
            (
                base_type.eq_ignore_ascii_case("application/x-www-form-urlencoded"),
                base_type.eq_ignore_ascii_case("multipart/form-data"),
            )
        };
        let body = Bytes::from_request(req, state)
            .await
            .map_err(IntoResponse::into_response)?;

        if is_post && is_form {
            return Ok(Self(form_to_input(&body)));
        }
        if is_post && is_multipart {
            // multipart 필드 파싱은 미지원 — 이 API 의 모든 클라이언트는 JSON 을 보낸다
            return Ok(Self(Map::new()));
        }
        if body.is_empty() {
            return Ok(Self(Map::new()));
        }
        let input = match serde_json::from_slice::<Value>(&body) {
            Ok(Value::Object(map)) => map,
            Ok(Value::Array(list)) => list
                .into_iter()
                .enumerate()
                .map(|(i, v)| (i.to_string(), v))
                .collect(),
            _ => Map::new(),
        };
        Ok(Self(input))
    }
}

/// PHP `$_POST` / `$_GET` 해석 — 같은 키는 마지막 값, `key[]` 형태는 배열
fn form_to_input(raw: &[u8]) -> Input {
    let pairs: Vec<(String, String)> = serde_urlencoded::from_bytes(raw).unwrap_or_default();
    let mut map = Map::new();
    for (key, value) in pairs {
        match key.find('[') {
            Some(idx) if idx > 0 => {
                let base = key[..idx].to_string();
                let entry = map.entry(base).or_insert_with(|| Value::Array(vec![]));
                match entry {
                    Value::Array(list) => list.push(Value::String(value)),
                    other => *other = Value::Array(vec![Value::String(value)]),
                }
            }
            _ => {
                map.insert(key, Value::String(value));
            }
        }
    }
    map
}

// ───────────────────────────── 핸들러: 공개 ─────────────────────────────

async fn health() -> Response {
    json_bytes(Bytes::from_static(HEALTH_BODY), StatusCode::OK)
}

/// 데모에서 막은 기능 — 요청 본문을 읽지 않고 거절한다
async fn demo_blocked() -> Response {
    AppError::Forbidden(demo::BLOCKED_MESSAGE.into()).into_response()
}

/// 데모 준비 확인 — 회원 테이블을 실제로 읽는다
async fn demo_ready(State(state): State<SharedState>) -> AppResult<Response> {
    crate::repo::ping_users(&state.db).await?;
    Ok(ok(&json!({ "status": "ok" })))
}

fn raw_response(
    body: impl Into<Body>,
    content_type: &'static str,
    cache_control: &'static str,
) -> Response {
    let mut res = Response::new(body.into());
    res.headers_mut()
        .insert(header::CONTENT_TYPE, HeaderValue::from_static(content_type));
    res.headers_mut().insert(
        header::CACHE_CONTROL,
        HeaderValue::from_static(cache_control),
    );
    res
}

async fn docs_spec() -> Response {
    raw_response(OPENAPI_JSON, "application/json; charset=utf-8", "no-store")
}

/// 회원 사이트(SPA) — `/app` 아래 모든 경로가 같은 HTML 을 받고, 화면 전환은 브라우저에서
/// History API 로 처리한다. 인증 메일 링크(`APP_BASE_URL/verify-email?token=…`)도 이 경로로 열린다.
/// 같은 오리진의 `/api/v1/*` 를 호출하므로 CORS 와 무관하다.
async fn web_app(State(state): State<SharedState>) -> Response {
    let mut res = raw_response(
        state.site.app.clone(),
        "text/html; charset=utf-8",
        "no-store",
    );
    let h = res.headers_mut();
    for (k, v) in [
        ("x-robots-tag", "noindex, nofollow"),
        ("x-content-type-options", "nosniff"),
        ("x-frame-options", "DENY"),
        ("referrer-policy", "no-referrer"),
        (
            "content-security-policy",
            "default-src 'none'; script-src 'unsafe-inline'; style-src 'unsafe-inline'; \
             img-src data:; connect-src 'self'; base-uri 'none'; form-action 'none'; frame-ancestors 'none'",
        ),
    ] {
        h.insert(k, HeaderValue::from_static(v));
    }
    res
}

/// 소개 페이지 (PHP LandingController) — 루트(`/`) 공개 HTML
async fn landing(State(state): State<SharedState>) -> Response {
    raw_response(
        state.site.landing.clone(),
        "text/html; charset=utf-8",
        "public, max-age=300",
    )
}

/// 크롤러 파일 (PHP SeoController)
async fn robots_txt(State(state): State<SharedState>) -> Response {
    raw_response(
        state.site.robots.clone(),
        "text/plain; charset=utf-8",
        "public, max-age=3600",
    )
}

async fn sitemap_xml(State(state): State<SharedState>) -> Response {
    raw_response(
        state.site.sitemap.clone(),
        "application/xml; charset=utf-8",
        "public, max-age=3600",
    )
}

async fn llms_txt(State(state): State<SharedState>) -> Response {
    raw_response(
        state.site.llms.clone(),
        "text/plain; charset=utf-8",
        "public, max-age=3600",
    )
}

async fn docs_ui() -> Response {
    raw_response(DOCS_HTML, "text/html; charset=utf-8", "no-store")
}

async fn jwks(State(state): State<SharedState>) -> Response {
    raw_response(
        state.jwt.jwks_body.clone(),
        "application/jwk-set+json; charset=utf-8",
        "public, max-age=3600",
    )
}

fn token_response(pair: TokenPair, status: StatusCode) -> Response {
    success(&pair, status)
}

async fn token_issue(
    State(state): State<SharedState>,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    JsonInput(input): JsonInput,
) -> AppResult<Response> {
    let dto = LoginRequest::from_input(&input)?;
    let ctx = LoginContext {
        ip: visitor_ip(state.config.demo_mode, Some(addr.ip()), &headers).to_string(),
        user_agent: header_line(&headers, header::USER_AGENT).into_owned(),
    };
    let pair = service::login(&state, dto, ctx).await?;
    Ok(token_response(pair, StatusCode::CREATED))
}

fn require_refresh_token(input: &Input) -> AppResult<String> {
    php::non_empty_str(input.get("refresh_token"))
        .map(str::to_string)
        .ok_or_else(|| AppError::validation(vec!["refresh_token 은 필수입니다.".into()]))
}

async fn token_refresh(
    State(state): State<SharedState>,
    JsonInput(input): JsonInput,
) -> AppResult<Response> {
    let token = require_refresh_token(&input)?;
    let pair = service::refresh(&state, &token).await?;
    Ok(token_response(pair, StatusCode::OK))
}

async fn token_revoke(
    State(state): State<SharedState>,
    JsonInput(input): JsonInput,
) -> AppResult<Response> {
    let token = require_refresh_token(&input)?;
    service::logout(&state, &token).await?;
    Ok(no_content())
}

async fn user_register(
    State(state): State<SharedState>,
    JsonInput(input): JsonInput,
) -> AppResult<Response> {
    let dto = RegisterRequest::from_input(&input)?;
    let id = service::register(&state, &dto).await?;
    Ok(success(
        &json!({ "id": id, "email": dto.email, "email_verified": false }),
        StatusCode::CREATED,
    ))
}

fn require_string_field(input: &Input, field: &str) -> AppResult<String> {
    php::non_empty_str(input.get(field))
        .map(str::to_string)
        .ok_or_else(|| AppError::validation(vec![format!("{field} 은(는) 필수입니다.")]))
}

async fn user_verify(
    State(state): State<SharedState>,
    JsonInput(input): JsonInput,
) -> AppResult<Response> {
    let token = require_string_field(&input, "token")?;
    service::verify_email(&state, &token).await?;
    Ok(ok(&json!({ "verified": true })))
}

async fn user_resend(
    State(state): State<SharedState>,
    JsonInput(input): JsonInput,
) -> AppResult<Response> {
    let email = require_string_field(&input, "email")?;
    let affiliation = input
        .get("affiliation")
        .and_then(Value::as_str)
        .and_then(Affiliation::try_from_str)
        .ok_or_else(|| {
            AppError::validation(vec![
                "affiliation 은(는) 필수이며 유효한 소속이어야 합니다.".into(),
            ])
        })?;
    service::resend_verification(&state, &email, affiliation.as_str()).await?;
    // 이메일 존재 여부를 노출하지 않도록 항상 202
    Ok(success(
        &json!({ "message": "인증 메일을 발송했습니다." }),
        StatusCode::ACCEPTED,
    ))
}

async fn log_store(
    State(state): State<SharedState>,
    JsonInput(input): JsonInput,
) -> AppResult<Response> {
    let dto = LogRequest::from_input(&input)?;
    service::record_log(&state, &dto).await?;
    Ok(json_bytes(
        Bytes::from_static(LOG_ACCEPTED_BODY),
        StatusCode::ACCEPTED,
    ))
}

// ───────────────────────────── 핸들러: 보호 ─────────────────────────────

async fn me_show(
    State(state): State<SharedState>,
    Extension(auth): Extension<AuthContext>,
) -> AppResult<Response> {
    Ok(ok(&service::me(&state, auth.user_id).await?))
}

async fn me_update(
    State(state): State<SharedState>,
    Extension(auth): Extension<AuthContext>,
    JsonInput(input): JsonInput,
) -> AppResult<Response> {
    let dto = UpdateMeRequest::from_input(&input)?;
    Ok(ok(&service::update_me(&state, dto, auth.user_id).await?))
}

async fn me_destroy(
    State(state): State<SharedState>,
    Extension(auth): Extension<AuthContext>,
    JsonInput(input): JsonInput,
) -> AppResult<Response> {
    // 본인 확인용 비밀번호 — 누락은 401 이 아니라 422
    let password = php::non_empty_str(input.get("password"))
        .map(str::to_string)
        .ok_or_else(|| AppError::validation(vec!["password 는 필수입니다.".into()]))?;
    service::withdraw(&state, auth.user_id, password).await?;
    Ok(no_content())
}

async fn operator_create(
    State(state): State<SharedState>,
    Extension(auth): Extension<AuthContext>,
    JsonInput(input): JsonInput,
) -> AppResult<Response> {
    require_operator(&auth)?;
    let dto = CreateOperatorRequest::from_input(&input)?;
    let id = service::create_operator_account(&state, &dto, auth.user_id).await?;
    Ok(success(
        &json!({ "id": id, "email": dto.email, "role": dto.role.value(), "email_verified": true }),
        StatusCode::CREATED,
    ))
}

async fn admin_index(
    State(state): State<SharedState>,
    Extension(auth): Extension<AuthContext>,
    RawQuery(query): RawQuery,
) -> AppResult<Response> {
    require_operator(&auth)?;
    let params = form_to_input(query.unwrap_or_default().as_bytes());
    let q = UserListQuery::from_params(&params)?;
    let (items, total) =
        service::list_users(&state, &q, auth.user_id, auth.affiliation_hint).await?;
    Ok(success_with_meta(
        &items,
        &service::pagination_meta(&q, total),
        StatusCode::OK,
    ))
}

/// `{id:\d+}` — 숫자가 아니면 라우트 불일치(404). (int) 캐스트처럼 범위 초과는 포화한다.
fn path_id(raw: &str) -> AppResult<i64> {
    if !is_digits(raw) {
        return Err(AppError::not_found());
    }
    Ok(raw.parse::<i64>().unwrap_or(i64::MAX))
}

async fn admin_show(
    State(state): State<SharedState>,
    Extension(auth): Extension<AuthContext>,
    Path(id): Path<String>,
) -> AppResult<Response> {
    let target = path_id(&id)?;
    require_operator(&auth)?;
    Ok(ok(&service::get_user(
        &state,
        target,
        auth.user_id,
        auth.affiliation_hint,
    )
    .await?))
}

async fn admin_update(
    State(state): State<SharedState>,
    Extension(auth): Extension<AuthContext>,
    Path(id): Path<String>,
    JsonInput(input): JsonInput,
) -> AppResult<Response> {
    let target = path_id(&id)?;
    require_operator(&auth)?;
    let dto = UpdateUserRequest::from_input(&input)?;
    service::update_user(&state, dto, target, auth.user_id).await?;
    // 수정 후 최신 상태 반환
    Ok(ok(&service::get_user(
        &state,
        target,
        auth.user_id,
        auth.affiliation_hint,
    )
    .await?))
}

/// DocsController::html() — PHP heredoc 결과와 바이트 단위로 같다
const DOCS_HTML: &str = r#"<!DOCTYPE html>
<html lang="ko">
<head>
  <meta charset="utf-8">
  <meta name="viewport" content="width=device-width, initial-scale=1">
  <title>AITessera API 문서</title>
  <script type="module" src="https://unpkg.com/rapidoc/dist/rapidoc-min.js"></script>
  <style>body { margin: 0; }</style>
</head>
<body>
  <rapi-doc
    spec-url="/api/v1/openapi.json"
    render-style="focused"
    nav-item-spacing="relaxed"
    show-header="false"
    allow-spec-url-load="false"
    allow-spec-file-load="false"
    allow-authentication="true"
    persist-auth="true"
    allow-try="true"
    schema-style="table"
    schema-expand-level="10"
    default-schema-tab="schema"
    theme="light"
    regular-font="-apple-system, BlinkMacSystemFont, 'Segoe UI', system-ui, sans-serif"
    style="height:100vh; width:100%;"
  ></rapi-doc>
</body>
</html>"#;

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::Ipv6Addr;

    fn headers_with_xff(values: &[&str]) -> HeaderMap {
        let mut headers = HeaderMap::new();
        for v in values {
            headers.append(X_FORWARDED_FOR, HeaderValue::from_str(v).unwrap());
        }
        headers
    }

    fn ip(s: &str) -> IpAddr {
        s.parse().unwrap()
    }

    #[test]
    fn app_경로만_정적_사이트로_판정한다() {
        assert!(is_app_path("/app"));
        assert!(is_app_path("/app/verify-email"));
        assert!(!is_app_path("/application"));
        assert!(!is_app_path("/api/v1/me"));
    }

    #[test]
    fn 소개_페이지와_크롤러_파일은_공개_정적_경로다() {
        for p in [
            "/",
            "/robots.txt",
            "/sitemap.xml",
            "/llms.txt",
            "/app",
            "/app/login",
        ] {
            assert!(is_static_page(p), "{p}");
        }
        assert!(!is_static_page("/api/v1/users"));
        assert!(!is_static_page("/index.php"));
    }

    #[test]
    fn 루프백_프록시면_xff_마지막_값을_쓴다() {
        let headers = headers_with_xff(&["203.0.113.7"]);
        assert_eq!(
            resolve_client_ip(Some(ip("127.0.0.1")), &headers),
            ip("203.0.113.7")
        );
    }

    #[test]
    fn 클라이언트가_넣은_앞쪽_값은_무시한다() {
        // 클라이언트가 위조한 값 뒤에 Apache 가 실제 접속 IP 를 덧붙인다
        let headers = headers_with_xff(&["1.2.3.4, 203.0.113.7"]);
        assert_eq!(
            resolve_client_ip(Some(ip("127.0.0.1")), &headers),
            ip("203.0.113.7")
        );
    }

    #[test]
    fn 헤더가_여러_줄이면_마지막_줄의_마지막_값을_쓴다() {
        let headers = headers_with_xff(&["1.2.3.4", "5.6.7.8 , 203.0.113.7 "]);
        assert_eq!(
            resolve_client_ip(Some(ip("::1")), &headers),
            ip("203.0.113.7")
        );
    }

    #[test]
    fn ipv6_클라이언트도_처리한다() {
        let headers = headers_with_xff(&["2001:db8::1"]);
        assert_eq!(
            resolve_client_ip(Some(ip("127.0.0.1")), &headers),
            ip("2001:db8::1")
        );
    }

    #[test]
    fn 루프백이_아닌_peer_는_xff_를_무시한다() {
        let headers = headers_with_xff(&["1.2.3.4"]);
        assert_eq!(
            resolve_client_ip(Some(ip("198.51.100.9")), &headers),
            ip("198.51.100.9")
        );
    }

    #[test]
    fn 루프백인데_헤더가_없으면_peer_를_쓴다() {
        assert_eq!(
            resolve_client_ip(Some(ip("127.0.0.1")), &HeaderMap::new()),
            IpAddr::V4(Ipv4Addr::LOCALHOST)
        );
    }

    #[test]
    fn 마지막_값이_ip_가_아니면_peer_를_쓴다() {
        for bad in ["unknown", "203.0.113.7:4321", "1.2.3.4, ", ""] {
            let headers = headers_with_xff(&[bad]);
            assert_eq!(
                resolve_client_ip(Some(ip("::1")), &headers),
                IpAddr::V6(Ipv6Addr::LOCALHOST),
                "값: {bad:?}"
            );
        }
    }

    #[test]
    fn peer_를_모르면_미지정_주소() {
        let headers = headers_with_xff(&["203.0.113.7"]);
        assert_eq!(
            resolve_client_ip(None, &headers),
            IpAddr::V4(Ipv4Addr::UNSPECIFIED)
        );
    }

    // ── 데모 모드 ──

    /// DB·Redis 없이 라우터만 띄운다. DB 연결은 지연되므로 DB 를 읽는 요청만 500 이 된다.
    fn test_router(demo_mode: bool) -> Router {
        let config = crate::config::Config {
            app_env: "testing".into(),
            app_debug: false,
            app_base_url: "http://localhost/app/".into(),
            db_host: "127.0.0.1".into(),
            db_port: 1,
            db_name: "none".into(),
            db_user: "none".into(),
            db_pass: String::new(),
            db_pool_max: 1,
            redis_host: String::new(),
            redis_port: 0,
            jwt_secret: "test-only-secret-0123456789abcdef0123".into(),
            jwt_algo: crate::config::JwtAlgorithm::Hs256,
            jwt_private_key_path: Default::default(),
            jwt_public_key_path: Default::default(),
            jwt_private_key_passphrase: String::new(),
            jwt_access_ttl: 900,
            jwt_refresh_ttl: 3600,
            email_verify_ttl: 3600,
            rate_limit_auth: 2,
            rate_limit_api: 100,
            app_timezone: chrono_tz::UTC,
            bind_addr: String::new(),
            demo_mode,
        };
        let connect = sqlx::mysql::MySqlConnectOptions::new()
            .host(&config.db_host)
            .port(config.db_port);
        let db = sqlx::mysql::MySqlPoolOptions::new()
            .acquire_timeout(std::time::Duration::from_millis(200))
            .connect_lazy_with(connect);
        router(std::sync::Arc::new(crate::state::AppState {
            site: crate::site::SitePages::new(&config.app_base_url, demo_mode),
            jwt: crate::jwt::JwtService::new(&config).unwrap(),
            config,
            db,
            queue: crate::infra::Queue::Memory(Default::default()),
            limiter: crate::infra::RateLimiter::Memory(Default::default()),
        }))
    }

    async fn call(app: &Router, method: &str, path: &str, visitor: &str) -> StatusCode {
        use tower::ServiceExt;
        let mut req = Request::builder()
            .method(method)
            .uri(path)
            .header("x-demo-client-ip", visitor)
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from("{}"))
            .unwrap();
        req.extensions_mut()
            .insert(ConnectInfo(SocketAddr::from(([172, 18, 0, 1], 40000))));
        app.clone().oneshot(req).await.unwrap().status()
    }

    const DEMO_BLOCKED: [&str; 4] = [
        "/api/v1/users",
        "/api/v1/users/verify",
        "/api/v1/users/verify/resend",
        "/api/v1/logs",
    ];

    #[tokio::test]
    async fn 데모에서는_가입과_로그_수집이_403_이다() {
        for path in DEMO_BLOCKED {
            // 레이트 리밋(2회)에 걸리지 않게 경로마다 새 라우터를 쓴다
            let status = call(&test_router(true), "POST", path, "203.0.113.1").await;
            assert_eq!(status, StatusCode::FORBIDDEN, "{path}");
        }
    }

    #[tokio::test]
    async fn 데모가_아니면_막지_않고_데모_주소도_없다() {
        for path in DEMO_BLOCKED {
            let status = call(&test_router(false), "POST", path, "203.0.113.1").await;
            assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{path}");
        }
        let app = test_router(false);
        for path in [demo::READY_PATH, "/favicon.ico", "/logo.svg"] {
            let status = call(&app, "GET", path, "203.0.113.1").await;
            assert_eq!(status, StatusCode::UNAUTHORIZED, "{path}");
        }
    }

    #[tokio::test]
    async fn 데모에서도_api_문서와_아이콘은_열려_있다() {
        let app = test_router(true);
        for path in ["/api/docs", "/api/v1/openapi.json", "/health", "/app/login"] {
            assert_eq!(call(&app, "GET", path, "203.0.113.1").await, StatusCode::OK);
        }
        for asset in &demo::ASSETS {
            let status = call(&app, "GET", asset.path, "203.0.113.1").await;
            assert_eq!(status, StatusCode::OK, "{}", asset.path);
        }
    }

    #[tokio::test]
    async fn 준비_확인은_db_가_없으면_실패한다() {
        let app = test_router(true);
        assert_eq!(
            call(&app, "GET", "/health", "203.0.113.1").await,
            StatusCode::OK
        );
        assert_eq!(
            call(&app, "GET", demo::READY_PATH, "203.0.113.1").await,
            StatusCode::INTERNAL_SERVER_ERROR
        );
    }

    #[tokio::test]
    async fn 데모에서만_방문자_ip_별로_요청을_센다() {
        for (demo_mode, other_visitor) in [
            (true, StatusCode::UNPROCESSABLE_ENTITY),
            (false, StatusCode::TOO_MANY_REQUESTS),
        ] {
            let app = test_router(demo_mode);
            for _ in 0..2 {
                call(&app, "POST", "/api/v1/tokens", "203.0.113.1").await;
            }
            assert_eq!(
                call(&app, "POST", "/api/v1/tokens", "203.0.113.1").await,
                StatusCode::TOO_MANY_REQUESTS
            );
            assert_eq!(
                call(&app, "POST", "/api/v1/tokens", "203.0.113.2").await,
                other_visitor
            );
        }
    }
}
