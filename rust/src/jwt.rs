//! JWT 발급·검증·JWKS (PHP `JwtIssuer` / `JwtAuthMiddleware` / `Jwks`).
//!
//! 서명·검증 암호 연산은 `jsonwebtoken` 라이브러리에 위임하고 허용 알고리즘을 1개로 고정한다.
//! PHP(lcobucci) 가 발급한 토큰은 iat/nbf/exp 가 마이크로초 실수(예: 1732700000.123456)일 수
//! 있으므로, 시간 클레임은 라이브러리 기본 검증(u64 전용)을 끄고 실수 허용 비교로 직접 검증한다.
//! 즉 PHP 발급 토큰 ↔ Rust 발급 토큰을 양쪽 서버가 서로 검증할 수 있다(무중단 교체 전제).

use std::collections::HashSet;

use anyhow::{bail, Context, Result};
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine;
use jsonwebtoken::{Algorithm, DecodingKey, EncodingKey, Header, Validation};
use rsa::pkcs1::DecodeRsaPublicKey;
use rsa::pkcs8::DecodePublicKey;
use rsa::traits::PublicKeyParts;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};

use crate::config::{Config, JwtAlgorithm};
use crate::domain::{Affiliation, UserRole};
use crate::error::AppError;

pub struct JwtService {
    algorithm: Algorithm,
    encoding_key: EncodingKey,
    decoding_key: DecodingKey,
    validation: Validation,
    kid: Option<String>,
    /// 미리 직렬화한 JWKS 응답 본문
    pub jwks_body: String,
    access_ttl: i64,
}

#[derive(Serialize)]
struct AccessClaims<'a> {
    iat: i64,
    nbf: i64,
    exp: i64,
    sub: String,
    aff: &'a str,
    role: i64,
}

/// 검증에 쓰는 클레임만 — 값 형식(정수/실수/문자열)은 PHP 와 같은 규칙으로 직접 판정하므로 `Value` 로 받는다.
/// `null` 클레임은 serde 가 None 으로 읽지만, iat·nbf·exp·sub·role 은 모두 필수라
/// 이전 구현(null → 숫자 아님 → 거절)과 같은 INVALID_TOKEN 응답이 된다.
#[derive(Deserialize)]
struct VerifyClaims {
    iat: Option<Value>,
    nbf: Option<Value>,
    exp: Option<Value>,
    sub: Option<Value>,
    role: Option<Value>,
    aff: Option<Value>,
}

/// 검증 결과 — 요청 컨텍스트에 실리는 인증 정보
#[derive(Debug, Clone, Copy)]
pub struct AuthContext {
    pub user_id: i64,
    pub role: UserRole,
    /// 토큰의 소속(aff) — 권한 판정에는 쓰지 않는다. DB 조회를 동시에 시작하기 위한 힌트로만 쓰고,
    /// 결과는 항상 DB 의 소속과 대조한다 (`service::list_users` 등).
    pub affiliation_hint: Option<Affiliation>,
}

impl JwtService {
    pub fn new(config: &Config) -> Result<Self> {
        let (algorithm, encoding_key, decoding_key, jwk) = match config.jwt_algo {
            JwtAlgorithm::Hs256 => (
                Algorithm::HS256,
                // jsonwebtoken 12 부터 빈 HMAC 키는 키 생성 단계에서 거부된다.
                EncodingKey::from_secret(config.jwt_secret.as_bytes())
                    .context("JWT_SECRET 이 비어 있거나 유효하지 않습니다.")?,
                DecodingKey::from_secret(config.jwt_secret.as_bytes())
                    .context("JWT_SECRET 이 비어 있거나 유효하지 않습니다.")?,
                None,
            ),
            JwtAlgorithm::Rs256 => {
                if !config.jwt_private_key_passphrase.is_empty() {
                    bail!("Rust 구현은 암호화된 개인키(JWT_PRIVATE_KEY_PASSPHRASE)를 지원하지 않습니다 — 복호화된 PEM 을 배치하세요.");
                }
                let private_pem =
                    std::fs::read(&config.jwt_private_key_path).with_context(|| {
                        format!(
                            "JWT 개인키 파일을 읽을 수 없습니다: {}",
                            config.jwt_private_key_path.display()
                        )
                    })?;
                let public_pem = std::fs::read_to_string(&config.jwt_public_key_path)
                    .with_context(|| {
                        format!(
                            "공개키 파일을 읽을 수 없습니다: {}",
                            config.jwt_public_key_path.display()
                        )
                    })?;
                (
                    Algorithm::RS256,
                    EncodingKey::from_rsa_pem(&private_pem)
                        .context("JWT 개인키 PEM 파싱에 실패했습니다.")?,
                    DecodingKey::from_rsa_pem(public_pem.as_bytes())
                        .context("공개키 PEM 파싱에 실패했습니다.")?,
                    Some(rsa_public_jwk(&public_pem, config.jwt_algo)?),
                )
            }
        };

        // 서명·알고리즘만 라이브러리가 검증하고, 시간 클레임은 verify() 에서 PHP 와 같은 순서로 검사한다.
        let mut validation = Validation::new(algorithm);
        validation.validate_exp = false;
        validation.validate_nbf = false;
        validation.validate_aud = false;
        validation.required_spec_claims = HashSet::new();

        let kid = jwk
            .as_ref()
            .and_then(|j| j["kid"].as_str().map(str::to_string));
        let keys = jwk.map(|j| vec![j]).unwrap_or_default();
        let jwks_body = serde_json::to_string(&json!({ "keys": keys }))?;

        Ok(Self {
            algorithm,
            encoding_key,
            decoding_key,
            validation,
            kid,
            jwks_body,
            access_ttl: config.jwt_access_ttl,
        })
    }

    pub fn access_ttl(&self) -> i64 {
        self.access_ttl
    }

    /// Access 토큰 발급 — iat·nbf=now, exp=now+TTL, sub=userId, aff, role
    pub fn issue_access_token(
        &self,
        user_id: i64,
        affiliation: &str,
        role: UserRole,
    ) -> Result<String, AppError> {
        let now = chrono::Utc::now().timestamp();
        let claims = AccessClaims {
            iat: now,
            nbf: now,
            exp: now + self.access_ttl,
            sub: user_id.to_string(),
            aff: affiliation,
            role: role.value(),
        };
        let mut header = Header::new(self.algorithm);
        header.kid = self.kid.clone();
        jsonwebtoken::encode(&header, &claims, &self.encoding_key)
            .map_err(|e| AppError::Internal(e.to_string()))
    }

    /// `Authorization` 헤더 값을 검증한다 (PHP JwtAuthMiddleware::authenticate 와 동일 순서·메시지)
    pub fn authenticate(&self, header_line: &str) -> Result<AuthContext, AppError> {
        let Some(jwt) = header_line.strip_prefix("Bearer ") else {
            return Err(AppError::Unauthorized("인증 토큰이 필요합니다.".into()));
        };
        if jwt.is_empty() {
            return Err(AppError::InvalidToken("토큰이 비어 있습니다.".into()));
        }
        // 파싱 + 서명(SignedWith) — 실패는 모두 INVALID_TOKEN
        // 필요한 클레임만 담는 구조체로 바로 역직렬화한다 (나머지 클레임은 건너뜀 — 맵 할당 없음)
        let claims =
            jsonwebtoken::decode::<VerifyClaims>(jwt, &self.decoding_key, &self.validation)
                .map_err(|_| AppError::invalid_token())?
                .claims;

        // 시간 클레임은 lcobucci 파서처럼 숫자(정수/실수/숫자 문자열)여야 한다 — 아니면 파싱 실패
        let time_claim = |v: &Option<Value>| -> Result<Option<f64>, AppError> {
            match v {
                None => Ok(None),
                Some(v) => crate::php::numeric_f64(v)
                    .map(Some)
                    .ok_or_else(AppError::invalid_token),
            }
        };
        let iat = time_claim(&claims.iat)?;
        let nbf = time_claim(&claims.nbf)?;
        let exp = time_claim(&claims.exp)?;

        let now = now_f64();
        // 만료는 TOKEN_EXPIRED 로 구분 (lcobucci isExpired: now >= exp)
        if exp.is_some_and(|e| now >= e) {
            return Err(AppError::token_expired());
        }
        // StrictValidAt — iat·nbf·exp 모두 필수, 미래 발급·미도래 거부
        match (iat, nbf, exp) {
            (Some(iat), Some(nbf), Some(_)) if iat <= now && nbf <= now => {}
            _ => return Err(AppError::invalid_token()),
        }

        let sub = claims.sub.as_ref().filter(|v| crate::php::is_numeric(v));
        let Some(user_id) = sub.and_then(crate::php::numeric_to_int) else {
            return Err(AppError::InvalidToken(
                "토큰에 유효한 사용자 식별자가 없습니다.".into(),
            ));
        };
        let role = claims
            .role
            .as_ref()
            .filter(|v| crate::php::is_numeric(v))
            .and_then(crate::php::numeric_to_int)
            .and_then(UserRole::try_from_int)
            .ok_or_else(|| AppError::InvalidToken("토큰에 유효한 회원구분이 없습니다.".into()))?;
        let affiliation_hint = claims
            .aff
            .as_ref()
            .and_then(Value::as_str)
            .and_then(Affiliation::try_from_str);
        Ok(AuthContext {
            user_id,
            role,
            affiliation_hint,
        })
    }
}

fn now_f64() -> f64 {
    let now = chrono::Utc::now();
    now.timestamp() as f64 + f64::from(now.timestamp_subsec_micros()) / 1_000_000.0
}

/// 공개키 PEM → RFC 7517 JWK (kid = RFC 7638 썸프린트)
fn rsa_public_jwk(pem: &str, algo: JwtAlgorithm) -> Result<Value> {
    let key = rsa::PublicKey::from_public_key_pem(pem)
        .or_else(|_| rsa::PublicKey::from_pkcs1_pem(pem))
        .context("공개키 PEM 파싱에 실패했습니다.")?;
    // rsa 0.10: 앞쪽 0 바이트를 잘라낸 big-endian 값 (RFC 7518 §6.3.1, 0.9 의 to_bytes_be 와 동일)
    let n = URL_SAFE_NO_PAD.encode(key.n_bytes());
    let e = URL_SAFE_NO_PAD.encode(key.e_bytes());
    let canonical = format!("{{\"e\":\"{e}\",\"kty\":\"RSA\",\"n\":\"{n}\"}}");
    let kid = URL_SAFE_NO_PAD.encode(Sha256::digest(canonical.as_bytes()));
    Ok(json!({
        "kty": "RSA",
        "use": "sig",
        "alg": algo.as_str(),
        "kid": kid,
        "n": n,
        "e": e,
    }))
}

/// SHA-256 hex — Refresh·이메일 인증 토큰 저장용 해시
pub fn sha256_hex(token: &str) -> String {
    hex::encode(Sha256::digest(token.as_bytes()))
}

/// `bin2hex(random_bytes(32))`
pub fn random_token() -> String {
    use rand::RngCore;
    let mut bytes = [0u8; 32];
    rand::rngs::OsRng.fill_bytes(&mut bytes);
    hex::encode(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;
    use rsa::pkcs8::{EncodePrivateKey, EncodePublicKey, LineEnding};
    use rsa::Generate;
    use std::path::PathBuf;

    fn config(algo: JwtAlgorithm, secret: &str, private: PathBuf, public: PathBuf) -> Config {
        Config {
            app_env: "test".into(),
            app_debug: false,
            app_base_url: String::new(),
            db_host: String::new(),
            db_port: 3306,
            db_name: String::new(),
            db_user: String::new(),
            db_pass: String::new(),
            db_pool_max: 1,
            redis_host: String::new(),
            redis_port: 6379,
            jwt_secret: secret.into(),
            jwt_algo: algo,
            jwt_private_key_path: private,
            jwt_public_key_path: public,
            jwt_private_key_passphrase: String::new(),
            jwt_access_ttl: 900,
            jwt_refresh_ttl: 3600,
            email_verify_ttl: 3600,
            rate_limit_auth: 10,
            rate_limit_api: 100,
            app_timezone: chrono_tz::UTC,
            bind_addr: String::new(),
            demo_mode: false,
        }
    }

    fn roundtrip(svc: &JwtService) {
        let token = svc
            .issue_access_token(42, "aivance", UserRole::Agency)
            .expect("발급");
        let ctx = svc.authenticate(&format!("Bearer {token}")).expect("검증");
        assert_eq!(ctx.user_id, 42);
        assert_eq!(ctx.role, UserRole::Agency);
        assert_eq!(ctx.affiliation_hint, Some(Affiliation::Aivance));
        // 서명 변조는 거부
        let mut tampered = token.clone();
        tampered.pop();
        tampered.push(if token.ends_with('A') { 'B' } else { 'A' });
        assert!(svc.authenticate(&format!("Bearer {tampered}")).is_err());
    }

    #[test]
    fn hs256_sign_verify_roundtrip() {
        let cfg = config(
            JwtAlgorithm::Hs256,
            "test-secret-at-least-32-bytes-long!!",
            PathBuf::new(),
            PathBuf::new(),
        );
        roundtrip(&JwtService::new(&cfg).expect("HS256 서비스"));
    }

    /// jsonwebtoken 12 는 빈 HMAC 키를 거부한다 → 기동 단계에서 오류
    #[test]
    fn hs256_empty_secret_is_rejected() {
        let cfg = config(JwtAlgorithm::Hs256, "", PathBuf::new(), PathBuf::new());
        assert!(JwtService::new(&cfg).is_err());
    }

    #[test]
    fn rs256_sign_verify_roundtrip_and_jwk() {
        let key = rsa::PrivateKey::generate();
        let dir = std::env::temp_dir().join(format!("aitessera-jwt-{}", random_token()));
        std::fs::create_dir_all(&dir).unwrap();
        let (private, public) = (dir.join("private.pem"), dir.join("public.pem"));
        std::fs::write(
            &private,
            key.to_pkcs8_pem(LineEnding::LF).unwrap().as_bytes(),
        )
        .unwrap();
        let public_pem = key
            .to_public_key()
            .to_public_key_pem(LineEnding::LF)
            .unwrap();
        std::fs::write(&public, &public_pem).unwrap();

        let svc = JwtService::new(&config(JwtAlgorithm::Rs256, "", private, public));
        std::fs::remove_dir_all(&dir).ok();
        let svc = svc.expect("RS256 서비스");
        roundtrip(&svc);

        // JWK: e=65537 은 앞쪽 0 없이 "AQAB", kid 는 RFC 7638 썸프린트, 토큰 헤더 kid 와 같다
        let jwk = rsa_public_jwk(&public_pem, JwtAlgorithm::Rs256).unwrap();
        assert_eq!(jwk["e"], "AQAB");
        let n = URL_SAFE_NO_PAD.decode(jwk["n"].as_str().unwrap()).unwrap();
        assert_eq!(
            n.len(),
            key.size(),
            "모듈러스 바이트 길이, 앞쪽 0 바이트 없음"
        );
        assert_ne!(n[0], 0);
        let token = svc
            .issue_access_token(1, "aivance", UserRole::Member)
            .unwrap();
        let header = jsonwebtoken::decode_header(&token).unwrap();
        assert_eq!(header.alg, Algorithm::RS256);
        assert_eq!(header.kid.as_deref(), jwk["kid"].as_str());
    }
}
