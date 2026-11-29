//! 비즈니스 로직 (PHP `AuthService` / `UserService` / `UserAdminService` / `LogService`).
//! 트랜잭션 경계·예외 종류·메시지는 PHP 구현과 같다.

use chrono::{Duration, NaiveDateTime};
use serde::Serialize;
use serde_json::{json, Value};

use crate::domain::{
    validate_profile, Affiliation, CreateOperatorRequest, LogRequest, LoginRequest, PatchCommon,
    RegisterRequest, UpdateMeRequest, UpdateUserRequest, UserListQuery, UserRole,
};
use crate::error::{AppError, AppResult};
use crate::infra::{password_hash, password_needs_rehash, password_verify, password_verify_dummy};
use crate::jwt::{random_token, sha256_hex};
use crate::php;
use crate::repo::{self, FieldValue, ListFilter, ListRow, ManageRow, NewUser, ProfileRow, UserRow};
use crate::response::{ser_datetime, ser_opt_datetime};
use crate::state::AppState;

pub const LOGIN_EVENT_QUEUE: &str = "login_event_queue";
pub const MAIL_QUEUE: &str = "mail_queue";
pub const LOG_QUEUE: &str = "log_queue";

pub const DATE_FORMAT: &str = "%Y-%m-%d %H:%M:%S";

/// 표준 토큰 응답 본문 (PHP `TokenPair::toArray`) — 필드 순서가 JSON 키 순서다
#[derive(Serialize)]
pub struct TokenPair {
    pub access_token: String,
    pub token_type: &'static str,
    pub expires_in: i64,
    pub refresh_token: String,
}

pub struct LoginContext {
    pub ip: String,
    pub user_agent: String,
}

/// 인증 판정에 쓰는 사용자 (PHP `User`)
struct User {
    id: i64,
    email: String,
    password_hash: String,
    affiliation: Affiliation,
    role: UserRole,
    is_active: bool,
    email_verified: bool,
}

impl User {
    fn from_row(row: UserRow) -> AppResult<Self> {
        Ok(Self {
            id: row.id as i64,
            affiliation: Affiliation::from_db(&row.affiliation)?,
            role: UserRole::from_db(i64::from(row.role))?,
            email: row.email,
            password_hash: row.password_hash,
            is_active: row.is_active,
            email_verified: row.email_verified_at.is_some(),
        })
    }
}

/// `Rows::nullableString` — 빈 문자열은 null
fn nullable_string(v: Option<String>) -> Option<String> {
    v.filter(|s| !s.is_empty())
}

/// `Rows::decodeJsonObject` + `$profile === [] ? null : $profile`
fn profile_value(v: Option<Value>) -> Value {
    match v {
        Some(v @ (Value::Object(_) | Value::Array(_))) if !php::is_empty_array(&v) => {
            php::php_normalize(v)
        }
        _ => Value::Null,
    }
}

fn fmt(dt: NaiveDateTime) -> String {
    dt.format(DATE_FORMAT).to_string()
}

// ───────────────────────────── 응답 뷰 ─────────────────────────────
// 필드 선언 순서 = PHP 배열 키 순서. Value 트리 대신 바로 직렬화한다.

/// /me 응답 (PHP `UserService::profile`)
#[derive(Serialize)]
pub struct ProfileView {
    id: u64,
    email: String,
    name: String,
    affiliation: &'static str,
    role: i64,
    contact: String,
    company: Option<String>,
    profile: Value,
    email_verified: bool,
    #[serde(serialize_with = "ser_datetime")]
    created_at: NaiveDateTime,
    /// 비밀번호 변경 시에만 덧붙는 새 토큰 쌍
    #[serde(skip_serializing_if = "Option::is_none")]
    tokens: Option<TokenPair>,
}

/// 회원 목록 항목
#[derive(Serialize)]
pub struct ListItem {
    id: u64,
    email: String,
    name: String,
    affiliation: &'static str,
    role: i64,
    is_active: bool,
    email_verified: bool,
    #[serde(serialize_with = "ser_datetime")]
    created_at: NaiveDateTime,
}

/// AdminUserView::toArray
#[derive(Serialize)]
pub struct ManageView {
    id: u64,
    email: String,
    name: String,
    affiliation: &'static str,
    role: i64,
    is_active: bool,
    contact: Option<String>,
    company: Option<String>,
    profile: Value,
    email_verified: bool,
    #[serde(serialize_with = "ser_opt_datetime")]
    last_login_at: Option<NaiveDateTime>,
    #[serde(serialize_with = "ser_datetime")]
    created_at: NaiveDateTime,
}

/// 목록 응답 meta (페이지네이션 4필드)
#[derive(Serialize)]
pub struct PageMeta {
    page: i64,
    per_page: i64,
    total: i64,
    last_page: i64,
}

/// 저장용 프로필 JSON — 빈 프로필은 NULL (PHP json_encode JSON_UNESCAPED_UNICODE)
fn profile_json(profile: &Value) -> Option<String> {
    if php::is_empty_array(profile) {
        None
    } else {
        Some(php::json_encode_unescaped_unicode(profile))
    }
}

// ───────────────────────────── AuthService ─────────────────────────────

pub async fn login(state: &AppState, req: LoginRequest, ctx: LoginContext) -> AppResult<TokenPair> {
    let email = req.email.clone();
    let result = login_inner(state, req).await;
    match &result {
        Ok(_) => record_login_event(state, &email, &ctx, true).await?,
        Err(AppError::InvalidCredentials(_) | AppError::EmailNotVerified(_)) => {
            record_login_event(state, &email, &ctx, false).await?
        }
        Err(_) => {}
    }
    result
}

async fn login_inner(state: &AppState, req: LoginRequest) -> AppResult<TokenPair> {
    let Some(row) =
        repo::find_active_by_email(&state.db, &req.email, req.affiliation.as_str()).await?
    else {
        // 계정 존재 여부가 응답 시간으로 드러나지 않도록 더미 검증을 거친다
        password_verify_dummy(req.password).await?;
        return Err(AppError::invalid_credentials());
    };
    let user = User::from_row(row)?;
    if !password_verify(req.password.clone(), user.password_hash.clone()).await? {
        return Err(AppError::invalid_credentials());
    }
    if !user.email_verified {
        return Err(AppError::email_not_verified());
    }
    // 토큰 저장과 최종 로그인 시각 갱신은 서로 독립 — 동시에 보낸다
    let (pair, ()) = tokio::try_join!(
        issue_pair(state, &state.db, user.id, user.affiliation, user.role),
        repo::update_last_login(&state.db, user.id, state.now()),
    )?;
    // 예전 파라미터로 만든 해시면 평문을 아는 지금 새 파라미터로 재해시해 둔다
    // (password_needs_rehash 방식 — 로그인할 때마다 점진적으로 전환된다)
    if password_needs_rehash(&user.password_hash) {
        let rehashed = password_hash(req.password).await?;
        // 검증한 해시를 조건으로 교체한다 — 그 사이 비밀번호가 바뀌었으면 건너뛴다
        repo::rehash_password(
            &state.db,
            user.id,
            &user.password_hash,
            &rehashed,
            state.now(),
        )
        .await?;
    }
    Ok(pair)
}

async fn record_login_event(
    state: &AppState,
    email: &str,
    ctx: &LoginContext,
    success: bool,
) -> AppResult<()> {
    state
        .queue
        .push(
            LOGIN_EVENT_QUEUE,
            &json!({
                "email": email,
                "ip": ctx.ip,
                "user_agent": ctx.user_agent,
                "success": success,
                "occurred_at": fmt(state.now()),
            }),
        )
        .await
}

/// Refresh 토큰 회전.
///
/// 동시성: 세션 종료(비활성화·비밀번호 변경·탈퇴·재사용 감지)와 경합하지 않도록 사용자 행 → 토큰 행
/// 순서로 FOR UPDATE 잠금을 잡고 상태를 다시 확인한 뒤 회전한다. 세션 종료 경로는 모두 같은
/// 트랜잭션에서 users 행을 먼저 갱신하므로 잠금 순서가 같아 교착이 없다.
pub async fn refresh(state: &AppState, refresh_token: &str) -> AppResult<TokenPair> {
    let hash = sha256_hex(refresh_token);
    let user_id = repo::find_refresh_token(&state.db, &hash)
        .await?
        .ok_or_else(AppError::invalid_token)?
        .user_id as i64;

    let mut tx = state.db.begin().await?;
    let user_row = repo::lock_by_id(&mut *tx, user_id).await?;
    let outcome = rotate_locked(state, &mut tx, &hash, user_row).await;
    match outcome {
        // 예상 못한 오류는 롤백 (PHP Database::transaction 의 Throwable 처리와 동일)
        Err(AppError::Internal(_)) => tx.rollback().await?,
        // 거절이어도 커밋한다 — 거절 경로에서 수행한 전체 폐기를 남겨야 한다 (PHP 는 거절을 트랜잭션 밖에서 던짐)
        _ => tx.commit().await?,
    }
    outcome
}

async fn rotate_locked(
    state: &AppState,
    tx: &mut sqlx::Transaction<'_, sqlx::MySql>,
    hash: &str,
    user_row: Option<repo::UserRow>,
) -> AppResult<TokenPair> {
    let token = repo::lock_refresh_token(&mut **tx, hash)
        .await?
        .ok_or_else(AppError::invalid_token)?;
    let now = state.now();
    // 폐기된 토큰 재사용 → 탈취 간주, 사용자 전체 토큰 무효화
    if token.closed_at.is_some() {
        repo::revoke_all_refresh_tokens(&mut **tx, token.user_id as i64, now).await?;
        return Err(AppError::InvalidToken(
            "재사용이 감지되어 모든 세션이 무효화되었습니다.".into(),
        ));
    }
    if token.expires_at <= now {
        return Err(AppError::token_expired());
    }
    let user = User::from_row(user_row.ok_or_else(AppError::invalid_token)?)?;

    // 비활성(정지) 계정은 세션을 연장할 수 없다 — 남은 리프레시 토큰도 모두 폐기
    if !user.is_active {
        repo::revoke_all_refresh_tokens(&mut **tx, user.id, now).await?;
        return Err(AppError::invalid_token());
    }

    // 회전: 이전 토큰 폐기 + 새 토큰 발급
    repo::revoke_refresh_token(&mut **tx, token.id as i64, now).await?;
    issue_pair(state, &mut **tx, user.id, user.affiliation, user.role).await
}

pub async fn logout(state: &AppState, refresh_token: &str) -> AppResult<()> {
    let Some(token) = repo::find_refresh_token(&state.db, &sha256_hex(refresh_token)).await? else {
        return Ok(()); // 멱등 — 이미 없는 토큰
    };
    if token.closed_at.is_none() {
        repo::revoke_refresh_token(&state.db, token.id as i64, state.now()).await?;
    }
    Ok(())
}

async fn issue_pair(
    state: &AppState,
    db: impl sqlx::MySqlExecutor<'_>,
    user_id: i64,
    affiliation: Affiliation,
    role: UserRole,
) -> AppResult<TokenPair> {
    let access = state
        .jwt
        .issue_access_token(user_id, affiliation.as_str(), role)?;
    let refresh = random_token();
    let expires_at = state.now() + Duration::seconds(state.config.jwt_refresh_ttl);
    repo::store_refresh_token(db, user_id, &sha256_hex(&refresh), expires_at).await?;
    Ok(TokenPair {
        access_token: access,
        token_type: "Bearer",
        expires_in: state.jwt.access_ttl(),
        refresh_token: refresh,
    })
}

// ───────────────────────────── UserService ─────────────────────────────

fn profile_view(row: ProfileRow) -> AppResult<ProfileView> {
    Ok(ProfileView {
        id: row.id,
        affiliation: Affiliation::from_db(&row.affiliation)?.as_str(),
        role: UserRole::from_db(i64::from(row.role))?.value(),
        email: row.email,
        name: row.name,
        contact: row.contact,
        company: nullable_string(row.company),
        profile: profile_value(row.profile),
        email_verified: row.email_verified_at.is_some(),
        created_at: row.created_at,
        tokens: None,
    })
}

pub async fn me(state: &AppState, user_id: i64) -> AppResult<ProfileView> {
    let row = repo::find_profile_by_id(&state.db, user_id)
        .await?
        .ok_or_else(|| AppError::NotFound("사용자를 찾을 수 없습니다.".into()))?;
    profile_view(row)
}

/// 공통 PATCH 필드 → UPDATE 컬럼 (name·contact·company·profile)
fn common_fields(
    common: &PatchCommon,
    affiliation: Affiliation,
) -> AppResult<Vec<(&'static str, FieldValue)>> {
    let mut fields = Vec::new();
    if let Some(name) = &common.name {
        fields.push(("name", FieldValue::Str(Some(name.clone()))));
    }
    if let Some(contact) = &common.contact {
        fields.push(("contact", FieldValue::Str(Some(contact.clone()))));
    }
    if common.has("company") {
        fields.push(("company", FieldValue::Str(common.company.clone())));
    }
    if common.has("profile") {
        let errors = validate_profile(affiliation, &common.profile);
        if !errors.is_empty() {
            return Err(AppError::validation(errors));
        }
        fields.push(("profile", FieldValue::Str(profile_json(&common.profile))));
    }
    Ok(fields)
}

async fn apply_update(
    state: &AppState,
    user_id: i64,
    fields: Vec<(&'static str, FieldValue)>,
    password: Option<String>,
    deactivating: bool,
) -> AppResult<()> {
    let hash = match password {
        Some(pw) => Some(password_hash(pw).await?),
        None => None,
    };
    let now = state.now();
    let mut tx = state.db.begin().await?;
    if !fields.is_empty() {
        repo::update_fields(&mut *tx, user_id, fields, now).await?;
    }
    if let Some(hash) = hash {
        repo::update_password(&mut *tx, user_id, &hash, now).await?;
        // 재설정 시 기존 세션을 삭제한다 — 폐기로 남기면 옛 기기의 refresh 가 재사용 감지를
        // 일으켜 회원이 새 비밀번호로 로그인한 세션까지 무효화된다
        repo::delete_all_refresh_tokens(&mut *tx, user_id).await?;
    } else if deactivating {
        // 비활성화 시 기존 세션(리프레시 토큰)을 즉시 끊는다
        repo::revoke_all_refresh_tokens(&mut *tx, user_id, now).await?;
    }
    tx.commit().await?;
    Ok(())
}

pub async fn update_me(
    state: &AppState,
    req: UpdateMeRequest,
    user_id: i64,
) -> AppResult<ProfileView> {
    let row = repo::find_by_id(&state.db, user_id)
        .await?
        .ok_or_else(|| AppError::NotFound("사용자를 찾을 수 없습니다.".into()))?;
    let user = User::from_row(row)?;
    // 비밀번호 변경 시 현재 비밀번호 검증
    if req.password.is_some() {
        // 비밀번호 변경은 새 세션을 발급하므로, 정지된 계정이 남은 Access 토큰으로 세션을 되살리지 못하게 막는다
        if !user.is_active {
            return Err(AppError::Forbidden(
                "비활성화된 계정은 이 작업을 수행할 수 없습니다.".into(),
            ));
        }
        let ok = match &req.current_password {
            Some(current) => password_verify(current.clone(), user.password_hash.clone()).await?,
            None => false,
        };
        if !ok {
            return Err(AppError::InvalidCredentials(
                "현재 비밀번호가 일치하지 않습니다.".into(),
            ));
        }
    }
    let fields = common_fields(&req.common, user.affiliation)?;
    let hash = match req.password {
        Some(pw) => Some(password_hash(pw).await?),
        None => None,
    };
    let now = state.now();
    let mut tx = state.db.begin().await?;
    if !fields.is_empty() {
        repo::update_fields(&mut *tx, user_id, fields, now).await?;
    }
    let tokens = match hash {
        Some(hash) => {
            repo::update_password(&mut *tx, user_id, &hash, now).await?;
            // 다른 기기 세션을 모두 끊고(삭제 — 재사용 감지 연쇄 무효화 방지), 현재 기기용 새 토큰 쌍을 발급한다
            repo::delete_all_refresh_tokens(&mut *tx, user_id).await?;
            Some(issue_pair(state, &mut *tx, user.id, user.affiliation, user.role).await?)
        }
        None => None,
    };
    tx.commit().await?;

    let mut profile = me(state, user_id).await?;
    profile.tokens = tokens;
    Ok(profile)
}

pub async fn withdraw(state: &AppState, user_id: i64, password: String) -> AppResult<()> {
    let row = repo::find_by_id(&state.db, user_id)
        .await?
        .ok_or_else(|| AppError::NotFound("사용자를 찾을 수 없습니다.".into()))?;
    let user = User::from_row(row)?;
    if !password_verify(password, user.password_hash).await? {
        return Err(AppError::InvalidCredentials(
            "비밀번호가 일치하지 않습니다.".into(),
        ));
    }
    let now = state.now();
    let mut tx = state.db.begin().await?;
    repo::soft_delete(&mut *tx, user_id, now).await?;
    repo::revoke_all_refresh_tokens(&mut *tx, user_id, now).await?;
    tx.commit().await?;
    Ok(())
}

pub async fn register(state: &AppState, req: &RegisterRequest) -> AppResult<i64> {
    if repo::email_exists(&state.db, &req.email, req.affiliation.as_str()).await? {
        return Err(AppError::AlreadyExists("이미 가입된 이메일입니다.".into()));
    }
    let now = state.now();
    let token = random_token();
    let expires_at = now + Duration::seconds(state.config.email_verify_ttl);
    let hash = password_hash(req.password.clone()).await?;

    let mut tx = state.db.begin().await?;
    let new_id = repo::create_user(
        &mut *tx,
        NewUser {
            email: &req.email,
            password_hash: &hash,
            affiliation: req.affiliation.as_str(),
            name: &req.name,
            contact: &req.contact,
            company: req.company.as_deref(),
            profile_json: profile_json(&req.profile),
            agreed_at: now,
            role: UserRole::Member, // 자가가입은 항상 일반회원
        },
    )
    .await?;
    repo::store_verification(&mut *tx, new_id, &sha256_hex(&token), expires_at).await?;
    tx.commit().await?;

    enqueue_verification_email(state, &req.email, &token).await?;
    Ok(new_id)
}

pub async fn create_operator_account(
    state: &AppState,
    req: &CreateOperatorRequest,
    creator_id: i64,
) -> AppResult<i64> {
    let creator = repo::find_by_id(&state.db, creator_id)
        .await?
        .ok_or_else(|| AppError::NotFound("생성 요청자를 찾을 수 없습니다.".into()))?;
    let creator = User::from_row(creator)?;
    // 정지된 계정은 토큰이 아직 유효해도 신규 계정을 만들 수 없다
    if !creator.is_active {
        return Err(AppError::Forbidden(
            "비활성화된 계정은 이 작업을 수행할 수 없습니다.".into(),
        ));
    }
    // 소속 스코핑 — 자기 소속 계정만 생성 가능
    if creator.affiliation != req.affiliation {
        return Err(AppError::Forbidden(
            "본인 소속의 계정만 생성할 수 있습니다.".into(),
        ));
    }
    if repo::email_exists(&state.db, &req.email, req.affiliation.as_str()).await? {
        return Err(AppError::AlreadyExists("이미 가입된 이메일입니다.".into()));
    }
    let now = state.now();
    let hash = password_hash(req.password.clone()).await?;
    let mut tx = state.db.begin().await?;
    let new_id = repo::create_user(
        &mut *tx,
        NewUser {
            email: &req.email,
            password_hash: &hash,
            affiliation: req.affiliation.as_str(),
            name: &req.name,
            contact: &req.contact,
            company: req.company.as_deref(),
            profile_json: profile_json(&req.profile),
            agreed_at: now,
            role: req.role,
        },
    )
    .await?;
    // 운영자가 신뢰 채널로 생성 → 이메일 인증 즉시 완료
    repo::mark_email_verified(&mut *tx, new_id, now).await?;
    tx.commit().await?;
    Ok(new_id)
}

pub async fn verify_email(state: &AppState, token: &str) -> AppResult<()> {
    let v = repo::find_verification(&state.db, &sha256_hex(token))
        .await?
        .ok_or_else(AppError::invalid_token)?;
    if v.closed_at.is_some() {
        return Err(AppError::InvalidToken(
            "이미 사용된 인증 토큰입니다.".into(),
        ));
    }
    let now = state.now();
    if v.expires_at <= now {
        return Err(AppError::TokenExpired("인증 토큰이 만료되었습니다.".into()));
    }
    let mut tx = state.db.begin().await?;
    repo::mark_email_verified(&mut *tx, v.user_id as i64, now).await?;
    repo::consume_verification(&mut *tx, v.id as i64, now).await?;
    tx.commit().await?;
    Ok(())
}

pub async fn resend_verification(
    state: &AppState,
    email: &str,
    affiliation: &str,
) -> AppResult<()> {
    let Some(row) = repo::find_active_by_email(&state.db, email, affiliation).await? else {
        return Ok(());
    };
    let user = User::from_row(row)?;
    if user.email_verified {
        return Ok(());
    }
    let token = random_token();
    let expires_at = state.now() + Duration::seconds(state.config.email_verify_ttl);
    let mut tx = state.db.begin().await?;
    repo::delete_unconsumed_verifications(&mut *tx, user.id).await?;
    repo::store_verification(&mut *tx, user.id, &sha256_hex(&token), expires_at).await?;
    tx.commit().await?;
    enqueue_verification_email(state, &user.email, &token).await
}

async fn enqueue_verification_email(state: &AppState, email: &str, token: &str) -> AppResult<()> {
    state
        .queue
        .push(
            MAIL_QUEUE,
            &json!({ "type": "email_verification", "to": email, "token": token }),
        )
        .await
}

// ───────────────────────────── UserAdminService ─────────────────────────────

fn list_item(row: ListRow) -> AppResult<ListItem> {
    Ok(ListItem {
        id: row.id,
        affiliation: Affiliation::from_db(&row.affiliation)?.as_str(),
        role: UserRole::from_db(i64::from(row.role))?.value(),
        email: row.email,
        name: row.name,
        is_active: row.is_active,
        email_verified: row.email_verified_at.is_some(),
        created_at: row.created_at,
    })
}

fn manage_view(row: ManageRow) -> AppResult<ManageView> {
    Ok(ManageView {
        id: row.id,
        affiliation: Affiliation::from_db(&row.affiliation)?.as_str(),
        role: UserRole::from_db(i64::from(row.role))?.value(),
        email: row.email,
        name: row.name,
        is_active: row.is_active,
        contact: nullable_string(row.contact),
        company: nullable_string(row.company),
        profile: profile_value(row.profile),
        email_verified: row.email_verified_at.is_some(),
        last_login_at: row.last_login_at,
        created_at: row.created_at,
    })
}

async fn require_active_operator(state: &AppState, operator_id: i64) -> AppResult<User> {
    let row = repo::find_by_id(&state.db, operator_id)
        .await?
        .ok_or_else(|| AppError::NotFound("요청자를 찾을 수 없습니다.".into()))?;
    let operator = User::from_row(row)?;
    if !operator.is_active {
        return Err(AppError::Forbidden(
            "비활성화된 계정은 이 작업을 수행할 수 없습니다.".into(),
        ));
    }
    Ok(operator)
}

/// 목록·건수 쿼리 — 서로 독립이므로 풀의 두 연결로 동시에 보낸다
async fn list_page(
    state: &AppState,
    query: &UserListQuery,
    affiliation: Affiliation,
) -> AppResult<(Vec<ListRow>, i64)> {
    let filter = ListFilter {
        affiliation: affiliation.as_str(),
        role: query.role.map(UserRole::value),
        is_active: query.is_active,
        search: query.search.as_deref(),
    };
    tokio::try_join!(
        repo::paginate_by_affiliation(
            &state.db,
            &filter,
            query.sort_column,
            query.sort_direction,
            query.per_page,
            query.offset(),
        ),
        repo::count_by_affiliation(&state.db, &filter),
    )
}

/// 운영자 확인 + 목록 조회.
///
/// 토큰에 소속 힌트가 있으면 운영자 확인과 목록 조회를 동시에 시작해 DB 왕복 1회를 줄인다.
/// 응답은 순차 실행과 같다 — 운영자 확인 결과(없음·비활성 → 오류)를 먼저 판정하고,
/// 힌트가 DB 의 소속과 다르면 미리 조회한 결과를 버리고 DB 소속으로 다시 조회한다.
/// 조회는 읽기 전용이라 버려지는 결과에 부작용이 없다.
pub async fn list_users(
    state: &AppState,
    query: &UserListQuery,
    operator_id: i64,
    affiliation_hint: Option<Affiliation>,
) -> AppResult<(Vec<ListItem>, i64)> {
    let (rows, total) = match affiliation_hint {
        Some(hint) => {
            let (operator, page) = tokio::join!(
                require_active_operator(state, operator_id),
                list_page(state, query, hint),
            );
            let operator = operator?;
            if operator.affiliation == hint {
                page?
            } else {
                list_page(state, query, operator.affiliation).await?
            }
        }
        None => {
            let operator = require_active_operator(state, operator_id).await?;
            list_page(state, query, operator.affiliation).await?
        }
    };
    let items = rows
        .into_iter()
        .map(list_item)
        .collect::<AppResult<Vec<_>>>()?;
    Ok((items, total))
}

/// 운영자 확인 + 회원 상세 조회 — `list_users` 와 같은 방식으로 두 조회를 동시에 보낸다
pub async fn get_user(
    state: &AppState,
    target_id: i64,
    operator_id: i64,
    affiliation_hint: Option<Affiliation>,
) -> AppResult<ManageView> {
    let row = match affiliation_hint {
        Some(hint) => {
            let (operator, row) = tokio::join!(
                require_active_operator(state, operator_id),
                repo::find_manageable_by_id(&state.db, target_id, hint.as_str()),
            );
            let operator = operator?;
            if operator.affiliation == hint {
                row?
            } else {
                repo::find_manageable_by_id(&state.db, target_id, operator.affiliation.as_str())
                    .await?
            }
        }
        None => {
            let operator = require_active_operator(state, operator_id).await?;
            repo::find_manageable_by_id(&state.db, target_id, operator.affiliation.as_str()).await?
        }
    };
    manage_view(row.ok_or_else(|| AppError::NotFound("회원을 찾을 수 없습니다.".into()))?)
}

pub async fn update_user(
    state: &AppState,
    req: UpdateUserRequest,
    target_id: i64,
    operator_id: i64,
) -> AppResult<()> {
    let operator = require_active_operator(state, operator_id).await?;
    let row = repo::find_manageable_by_id(&state.db, target_id, operator.affiliation.as_str())
        .await?
        .ok_or_else(|| AppError::NotFound("회원을 찾을 수 없습니다.".into()))?;
    let target_affiliation = Affiliation::from_db(&row.affiliation)?;
    if target_id == operator_id {
        if req.common.has("role") {
            return Err(AppError::Forbidden(
                "본인 계정의 회원구분은 변경할 수 없습니다.".into(),
            ));
        }
        if req.common.has("is_active") {
            return Err(AppError::Forbidden(
                "본인 계정의 활성 상태는 변경할 수 없습니다.".into(),
            ));
        }
    }
    let mut fields = common_fields(&req.common, target_affiliation)?;
    if let Some(role) = req.role {
        fields.push(("role", FieldValue::Int(role.value())));
    }
    if let Some(active) = req.is_active {
        fields.push(("is_active", FieldValue::Int(i64::from(active))));
    }
    let deactivating = req.is_active == Some(false);
    apply_update(state, target_id, fields, req.password, deactivating).await
}

// ───────────────────────────── LogService ─────────────────────────────

pub async fn record_log(state: &AppState, req: &LogRequest) -> AppResult<()> {
    state.queue.push(LOG_QUEUE, &req.to_payload()).await
}

/// 목록 응답 meta (페이지네이션 4필드)
pub fn pagination_meta(query: &UserListQuery, total: i64) -> PageMeta {
    let last_page = ((total as f64) / (query.per_page as f64)).ceil().max(1.0) as i64;
    PageMeta {
        page: query.page,
        per_page: query.per_page,
        total,
        last_page,
    }
}
