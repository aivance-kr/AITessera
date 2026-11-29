//! 인프라 어댑터 — 큐(Redis 리스트)·레이트 리밋(sliding window)·비밀번호 해시.
//!
//! 큐 포맷은 PHP `RedisQueue` 와 같다(LPUSH 채널 + JSON) — 기존 PHP 워커(mail:work·log:work·
//! security:scan)가 Rust 서버가 적재한 메시지를 그대로 소비한다.

use std::collections::{HashMap, VecDeque};
use std::sync::Mutex;

use redis::aio::ConnectionManager;

use crate::error::{AppError, AppResult};

// ───────────────────────────── 큐 ─────────────────────────────

pub enum Queue {
    Redis(ConnectionManager),
    /// APP_ENV=testing — PHP InMemoryQueue 와 동일하게 Redis 없이 동작
    Memory(Mutex<HashMap<String, VecDeque<String>>>),
}

impl Queue {
    /// `payload` 는 PHP 정규화가 끝난 값이어야 한다 (`Value` 는 `PhpNormalized` 로 감싸 넘긴다)
    pub async fn push<T: serde::Serialize + ?Sized>(
        &self,
        channel: &str,
        payload: &T,
    ) -> AppResult<()> {
        let body = php_json_encode(payload);
        match self {
            Self::Redis(conn) => {
                let mut conn = conn.clone();
                redis::cmd("LPUSH")
                    .arg(channel)
                    .arg(body)
                    .query_async::<i64>(&mut conn)
                    .await?;
            }
            Self::Memory(store) => {
                store
                    .lock()
                    .map_err(|_| AppError::Internal("queue lock poisoned".into()))?
                    .entry(channel.to_string())
                    .or_default()
                    .push_front(body);
            }
        }
        Ok(())
    }
}

/// PHP `json_encode($v)` 기본 플래그 재현 — 비ASCII 는 `\uXXXX`, `/` 는 `\/` 로 이스케이프.
/// 원본을 복제하지 않고 직렬화하며, 이스케이프 결과는 한 버퍼에 바로 쓴다.
pub fn php_json_encode<T: serde::Serialize + ?Sized>(v: &T) -> String {
    use std::fmt::Write as _;
    let raw = serde_json::to_string(v).unwrap_or_else(|_| "null".into());
    // 순수 ASCII·슬래시 없음이면 그대로 반환 (추가 할당 없음)
    if raw.bytes().all(|b| b.is_ascii() && b != b'/') {
        return raw;
    }
    let mut out = String::with_capacity(raw.len() + 16);
    for ch in raw.chars() {
        match ch {
            '/' => out.push_str("\\/"),
            c if c.is_ascii() => out.push(c),
            c => {
                let mut buf = [0u16; 2];
                for unit in c.encode_utf16(&mut buf) {
                    let _ = write!(out, "\\u{unit:04x}");
                }
            }
        }
    }
    out
}

// ───────────────────────────── 레이트 리밋 ─────────────────────────────

/// symfony/rate-limiter `SlidingWindowLimiter` 알고리즘을 Redis Lua 로 원자 실행한다.
/// 거절된 요청도 hit 로 누적되는 점까지 원본과 같다.
/// 반환: {accepted(0|1), wait_seconds(string float)}
const SLIDING_WINDOW_LUA: &str = r#"
local key = KEYS[1]
local now = tonumber(ARGV[1])
local interval = tonumber(ARGV[2])
local limit = tonumber(ARGV[3])
local data = redis.call('HMGET', key, 'end', 'hits', 'prev')
local wend, hits, prev
if not data[1] then
  wend = now + interval; hits = 0; prev = 0
else
  wend = tonumber(data[1]); hits = tonumber(data[2]); prev = tonumber(data[3])
  if now > wend then
    local next_end = wend + interval
    if now < next_end then prev = hits; wend = next_end else prev = 0; wend = now + interval end
    hits = 0
  end
end
local function hit_count()
  local start = wend - interval
  local pct = math.min((now - start) / interval, 1)
  return math.floor(prev * (1 - pct) + hits)
end
local available = math.max(0, limit - hit_count())
local accepted = 0
local wait = 0
if available >= 1 then
  accepted = 1
else
  local remaining = limit - hit_count()
  local start = wend - interval
  local passed = now - start
  local wpassed = math.min(passed / interval, 1)
  local releasable = math.max(1, limit - math.floor(prev * (1 - wpassed)))
  local remaining_window = interval - passed
  local needed = 1 - remaining
  if releasable >= needed then
    wait = needed * (remaining_window / math.max(1, releasable))
  else
    wait = (wend - now) + (needed - releasable) * (interval / limit)
  end
end
hits = hits + 1
redis.call('HSET', key, 'end', tostring(wend), 'hits', hits, 'prev', prev)
redis.call('EXPIRE', key, math.ceil(interval * 2) + 1)
return {accepted, tostring(wait)}
"#;

pub enum RateLimiter {
    Redis {
        conn: ConnectionManager,
        script: Box<redis::Script>,
    },
    Memory(Mutex<HashMap<String, Window>>),
}

pub struct Window {
    end: f64,
    hits: i64,
    prev: i64,
}

pub const RATE_INTERVAL: f64 = 60.0;

impl RateLimiter {
    pub fn redis(conn: ConnectionManager) -> Self {
        Self::Redis {
            conn,
            script: Box::new(redis::Script::new(SLIDING_WINDOW_LUA)),
        }
    }

    /// 토큰 1개 소비 — 거절이면 Some(Retry-After 초)
    pub async fn consume(
        &self,
        id: &str,
        ip: std::net::IpAddr,
        limit: i64,
    ) -> AppResult<Option<i64>> {
        let now = now_f64();
        let (accepted, wait) = match self {
            Self::Redis { conn, script } => {
                let mut conn = conn.clone();
                let key = format!("ratelimit:rust:{id}:{ip}");
                let (accepted, wait): (i64, String) = script
                    .key(key)
                    .arg(format!("{now:.6}"))
                    .arg(RATE_INTERVAL)
                    .arg(limit)
                    .invoke_async(&mut conn)
                    .await?;
                (accepted == 1, wait.parse::<f64>().unwrap_or(0.0))
            }
            Self::Memory(store) => {
                let mut map = store
                    .lock()
                    .map_err(|_| AppError::Internal("limiter lock poisoned".into()))?;
                let w = map.entry(format!("{id}:{ip}")).or_insert(Window {
                    end: now + RATE_INTERVAL,
                    hits: 0,
                    prev: 0,
                });
                memory_consume(w, now, limit)
            }
        };
        if accepted {
            return Ok(None);
        }
        // PHP: max(1, floor(now + wait) - floor(now))
        let retry_after = ((now + wait).floor() as i64 - now.floor() as i64).max(1);
        Ok(Some(retry_after))
    }
}

fn memory_consume(w: &mut Window, now: f64, limit: i64) -> (bool, f64) {
    if now > w.end {
        let next_end = w.end + RATE_INTERVAL;
        if now < next_end {
            w.prev = w.hits;
            w.end = next_end;
        } else {
            w.prev = 0;
            w.end = now + RATE_INTERVAL;
        }
        w.hits = 0;
    }
    let hit_count = |w: &Window| {
        let pct = ((now - (w.end - RATE_INTERVAL)) / RATE_INTERVAL).min(1.0);
        (w.prev as f64 * (1.0 - pct) + w.hits as f64).floor() as i64
    };
    let available = (limit - hit_count(w)).max(0);
    let mut wait = 0.0;
    let accepted = available >= 1;
    if !accepted {
        let remaining = limit - hit_count(w);
        let passed = now - (w.end - RATE_INTERVAL);
        let wpassed = (passed / RATE_INTERVAL).min(1.0);
        let releasable = (limit as f64 - (w.prev as f64 * (1.0 - wpassed)).floor()).max(1.0);
        let needed = (1 - remaining) as f64;
        wait = if releasable >= needed {
            needed * ((RATE_INTERVAL - passed) / releasable.max(1.0))
        } else {
            (w.end - now) + (needed - releasable) * (RATE_INTERVAL / limit as f64)
        };
    }
    w.hits += 1;
    (accepted, wait)
}

fn now_f64() -> f64 {
    let now = chrono::Utc::now();
    now.timestamp() as f64 + f64::from(now.timestamp_subsec_micros()) / 1_000_000.0
}

// ───────────────────────────── 비밀번호 해시 ─────────────────────────────
//
// 파라미터는 OWASP 최소 권장치(m=19MiB, t=2, p=1) — PHP PasswordHasher::OPTIONS 와 같다.
// 해시 문자열(PHC)에 파라미터가 들어 있으므로 예전(m=64MiB, t=4) 해시도 그대로 검증되고,
// 로그인 성공 시 password_needs_rehash() 로 점진적으로 새 파라미터로 전환한다.
//
// Argon2id 는 CPU·메모리 집약 연산이라 blocking 풀에서 실행하되, 동시 해시 수를 CPU 코어 수로
// 제한한다 — 로그인 폭주 시 blocking 풀이 스레드를 수백 개 띄워 해시 메모리를 동시에 잡는(메모리 폭증)
// 상황을 막는다. 코어 수 이상 동시에 돌려도 처리량은 늘지 않으므로 지연·처리량 손해는 없다.
// (작업 메모리 풀 재사용도 시험했으나 지연 개선 없이 상주 메모리만 늘어 채택하지 않았다)

/// Argon2id 메모리 비용(KiB) = 19MiB
const HASH_MEMORY_KIB: u32 = 19_456;
/// Argon2id 반복 횟수
const HASH_TIME_COST: u32 = 2;
/// Argon2id 병렬도
const HASH_THREADS: u32 = 1;

/// 없는 계정 검증용 더미 해시(현재 파라미터, 임의 평문 — 절대 일치하지 않는다). PHP 와 같은 값.
const DUMMY_HASH: &str =
    "$argon2id$v=19$m=19456,t=2,p=1$RUNQVzNYU0cyVk0xSDFnUA$cFlDWPMWUGaybBhxYsfMLucC2KlpQgOZnZ0e48KKqGU";

/// 동시 해시 수 상한 = CPU 코어 수
static HASH_PERMITS: std::sync::LazyLock<tokio::sync::Semaphore> = std::sync::LazyLock::new(|| {
    let cores = std::thread::available_parallelism().map_or(4, std::num::NonZero::get);
    tokio::sync::Semaphore::new(cores)
});

/// CPU 집약 해시 연산을 동시성 상한 안에서 blocking 풀로 보낸다
async fn run_hashing<R: Send + 'static>(f: impl FnOnce() -> R + Send + 'static) -> AppResult<R> {
    let _permit = HASH_PERMITS
        .acquire()
        .await
        .map_err(|e| AppError::Internal(e.to_string()))?;
    tokio::task::spawn_blocking(f)
        .await
        .map_err(|e| AppError::Internal(e.to_string()))
}

/// `password_hash($pw, PASSWORD_ARGON2ID, PasswordHasher::OPTIONS)` 와 동일한 PHC 문자열.
pub async fn password_hash(password: String) -> AppResult<String> {
    run_hashing(move || {
        use argon2::password_hash::{rand_core::OsRng, PasswordHasher, SaltString};
        let params = argon2::Params::new(HASH_MEMORY_KIB, HASH_TIME_COST, HASH_THREADS, Some(32))
            .map_err(|e| AppError::Internal(e.to_string()))?;
        let hasher =
            argon2::Argon2::new(argon2::Algorithm::Argon2id, argon2::Version::V0x13, params);
        let salt = SaltString::generate(&mut OsRng);
        hasher
            .hash_password(password.as_bytes(), &salt)
            .map(|h| h.to_string())
            .map_err(|e| AppError::Internal(e.to_string()))
    })
    .await?
}

/// `password_needs_rehash($hash, PASSWORD_ARGON2ID, OPTIONS)` — 현재 알고리즘·파라미터와 다르면 true.
/// bcrypt·argon2i·파싱 불가 해시도 true.
pub fn password_needs_rehash(hash: &str) -> bool {
    use argon2::password_hash::PasswordHash;
    let Ok(parsed) = PasswordHash::new(hash) else {
        return true;
    };
    if parsed.algorithm != argon2::Algorithm::Argon2id.ident() || parsed.version != Some(0x13) {
        return true;
    }
    argon2::Params::try_from(&parsed).map_or(true, |p| {
        p.m_cost() != HASH_MEMORY_KIB || p.t_cost() != HASH_TIME_COST || p.p_cost() != HASH_THREADS
    })
}

/// 계정이 없을 때도 실제 검증과 같은 비용(시간·세마포어 점유)을 치르게 한다 —
/// 응답 시간으로 계정 존재를 추측하는 사용자 열거를 막는다. 결과는 항상 false.
pub async fn password_verify_dummy(password: String) -> AppResult<bool> {
    password_verify(password, DUMMY_HASH.to_owned()).await
}

/// `password_verify()` — argon2id/argon2i(PHC) 및 bcrypt(`$2y$`) 해시 지원
pub async fn password_verify(password: String, hash: String) -> AppResult<bool> {
    run_hashing(move || {
        if hash.starts_with("$argon2") {
            use argon2::password_hash::{PasswordHash, PasswordVerifier};
            return PasswordHash::new(&hash).ok().is_some_and(|parsed| {
                argon2::Argon2::default()
                    .verify_password(password.as_bytes(), &parsed)
                    .is_ok()
            });
        }
        if hash.starts_with("$2") {
            return bcrypt::verify(password.as_bytes(), &hash).unwrap_or(false);
        }
        false
    })
    .await
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn php_json_encode_matches_php_defaults() {
        assert_eq!(
            php_json_encode(&crate::php::PhpNormalized(&json!({"a": "한/b", "c": {}}))),
            "{\"a\":\"\\ud55c\\/b\",\"c\":[]}"
        );
    }

    #[tokio::test]
    async fn password_hash_roundtrip() {
        let hash = password_hash("pw-한글".into()).await.unwrap();
        assert!(hash.starts_with("$argon2id$v=19$m=19456,t=2,p=1$"));
        assert!(password_verify("pw-한글".into(), hash.clone())
            .await
            .unwrap());
        assert!(!password_verify("wrong".into(), hash).await.unwrap());
        assert!(!password_verify("x".into(), "$argon2id$broken".into())
            .await
            .unwrap());
    }

    /// PHP 기본(m=65536,t=4,p=1) 으로 만든 예전 해시 — 평문 "pw-한글"
    async fn legacy_hash() -> String {
        run_hashing(|| {
            use argon2::password_hash::{rand_core::OsRng, PasswordHasher, SaltString};
            let params = argon2::Params::new(65_536, 4, 1, Some(32)).unwrap();
            argon2::Argon2::new(argon2::Algorithm::Argon2id, argon2::Version::V0x13, params)
                .hash_password("pw-한글".as_bytes(), &SaltString::generate(&mut OsRng))
                .unwrap()
                .to_string()
        })
        .await
        .unwrap()
    }

    #[tokio::test]
    async fn legacy_hash_still_verifies_and_needs_rehash() {
        let legacy = legacy_hash().await;
        assert!(password_verify("pw-한글".into(), legacy.clone())
            .await
            .unwrap());
        assert!(password_needs_rehash(&legacy));
        assert!(password_needs_rehash(&bcrypt::hash("pw", 4).unwrap()));
        assert!(password_needs_rehash("$argon2id$broken"));

        let current = password_hash("pw-한글".into()).await.unwrap();
        assert!(!password_needs_rehash(&current));
    }

    #[tokio::test]
    async fn dummy_verify_never_matches() {
        assert!(!password_verify_dummy("anything".into()).await.unwrap());
        assert!(!password_needs_rehash(DUMMY_HASH));
    }

    #[test]
    fn memory_window_rejects_after_limit() {
        let mut w = Window {
            end: 1000.0 + RATE_INTERVAL,
            hits: 0,
            prev: 0,
        };
        for _ in 0..3 {
            assert!(memory_consume(&mut w, 1000.5, 3).0);
        }
        assert!(!memory_consume(&mut w, 1000.5, 3).0);
    }
}
