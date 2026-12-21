# AITessera — Rust (Axum + SQLx) 포팅

PHP 구현(`src/`)과 **같은 요청 파라미터·응답 본문·상태코드·에러 코드/메시지**를 갖는 Rust 서버다.
같은 MySQL 스키마·Redis 큐·`.env`·JWT 키를 그대로 사용하므로, PHP 서버 옆에 띄워 성능을 비교한 뒤
웹서버(Apache) 프록시 대상만 바꿔 교체할 수 있다.

| 구분 | PHP | Rust |
|------|-----|------|
| HTTP | PSR-15 Relay + FastRoute | Axum 0.8 (+ tower-http) |
| DB | PDO (prepared) | SQLx 0.9 MySQL (prepared, 커넥션 풀) |
| JWT | lcobucci/jwt | jsonwebtoken 12 (`rust_crypto`, 알고리즘 고정, HS256/RS256) |
| 비밀번호 | `password_hash(ARGON2ID, OPTIONS)` | argon2 (m=19456,t=2,p=1 — OWASP 최소 권장, PHC 문자열 호환), bcrypt 검증, 로그인 시 재해시 |
| 레이트 리밋 | symfony sliding_window | 같은 알고리즘을 Redis Lua 로 원자 실행 |
| 큐 | Redis LPUSH + `json_encode` | 같은 채널·같은 JSON 인코딩 (PHP 워커가 그대로 소비) |

## 구조

```
rust/
├── Cargo.toml
├── static/openapi.json     # PHP 어트리뷰트에서 생성한 스펙 스냅샷 (컴파일 시 내장)
├── scripts/
│   ├── parity_check.py     # PHP ↔ Rust 응답 동등성 검사 (87개 시나리오)
│   ├── bench.sh            # 부하 비교 (oha 또는 ab)
│   └── dump_openapi.php    # openapi.json 스냅샷 재생성
└── src/
    ├── main.rs             # 부팅: .env → 설정 → 풀/Redis → 라우터
    ├── config.rs           # Config::fromEnv 와 같은 키·기본값·fail-fast
    ├── http.rs             # 라우트·미들웨어(Cors/RateLimit/JwtAuth/RoleGuard)·컨트롤러
    ├── service.rs          # AuthService / UserService / UserAdminService / LogService
    ├── repo.rs             # Repository (SQL 은 PHP 와 동일, 바인딩만 사용)
    ├── domain.rs           # enum·요청 DTO·검증(Respect\Validation 메시지 재현)·프로필 스키마
    ├── jwt.rs              # 발급·검증·JWKS
    ├── infra.rs            # Redis 큐·레이트 리밋·Argon2
    ├── php.rs              # PHP 의미론 재현(is_numeric, empty, FILTER_VALIDATE_EMAIL …)
    ├── error.rs / response.rs / state.rs
```

미들웨어 순서는 PHP 파이프라인과 같다 —
`ErrorHandler → TrailingSlash → Cors → RateLimit → JwtAuth → RoleGuard → RouteDispatch`.
그래서 토큰 없이 없는 경로를 호출하면 404 가 아니라 401, 예외로 끝난 응답에는 CORS 헤더가 없는 점까지 같다.

## 실행

Rust **1.94 이상**이 필요하다(sqlx 0.9 요구 사항, `Cargo.toml` 의 `rust-version`).

```bash
cd rust
cargo build --release
./target/release/aitessera          # 기본 127.0.0.1:8306
```

`.env` 는 현재 디렉터리부터 상위로 찾는다(저장소 루트 `.env` 를 그대로 사용). 프로세스 환경변수가 `.env` 보다 우선한다.

Rust 전용 추가 환경변수:

| 키 | 기본값 | 설명 |
|----|--------|------|
| `RUST_BIND_ADDR` | `127.0.0.1:8306` | 리슨 주소 |
| `DB_POOL_MAX` | `32` | SQLx 커넥션 풀 크기 |
| `APP_TIMEZONE` | `UTC` | **PHP `date.timezone` 과 같아야 한다** — DATETIME 저장/표시 문자열이 이 값 기준 |
| `RUST_LOG` | `info,sqlx=warn` | 로그 레벨 |

## 소개 페이지 (`/`) · 크롤러 파일

PHP `LandingController`·`SeoController` 를 옮긴 공개 페이지다. 인증·레이트 리밋 대상이 아니다.

| 경로 | 내용 |
|------|------|
| `/` | 소개 페이지 — `rust/static/landing.html` 을 내장, `{{version}}`·`{{base_url}}` 은 부팅 시 한 번 치환 |
| `/robots.txt`, `/sitemap.xml`, `/llms.txt` | 검색·AI 크롤러용 파일 (`/api/`·`/app/` 은 크롤링 제외) |

- 절대 URL(canonical·OG·sitemap)은 `APP_BASE_URL` 의 **오리진**으로 만든다. 운영 값이 `https://tessera.aivance.kr/app/` 이어도 `https://tessera.aivance.kr/` 가 된다.
- 소개 페이지의 "데모 계정으로 접속" 버튼은 `/app/login?demo=1` 로 이동하고, 로그인 화면이 데모 계정(`admin@aivance.test`, 소속 `aivance`)으로 자동 로그인한다.
  운영 DB 에 이 계정이 있어야 동작한다. 계정과 비밀번호는 페이지에 공개되어 있으므로 데모 데이터만 두는 서버에서만 쓴다.

## 회원 사이트 (`/app`)

Rust 서버가 API 와 함께 제공하는 실제 회원 사이트다. `rust/static/app.html`(단일 HTML, 외부 의존 없음)을 바이너리에
내장(`include_str!`)하므로 별도 배포 단계가 없고 PHP 코드는 건드리지 않는다.
`/app` 아래 모든 경로가 같은 HTML 을 받고, 화면 전환은 브라우저의 History API 가 처리한다.

| 경로 | 화면 |
|------|------|
| `/app/login` | 로그인 (로그인 상태 유지, 미인증 시 인증 메일 재발송) |
| `/app/signup` | 회원가입 — 소속별 프로필 입력(aicura: 나이·성별·출신, aicopia: 성별·생일·주소) |
| `/app/verify-email?token=…` | 이메일 인증 — 인증 메일 링크가 여는 화면 |
| `/app/me`, `/app/me/edit` | 내 정보 조회·수정 (변경한 항목만 PATCH) |
| `/app/security` | 액세스 토큰 클레임·만료 표시, 서버/브라우저(RS256+JWKS) 검증, 토큰 갱신(rotation), 비밀번호 변경, 회원 탈퇴 |
| `/app/admin`, `/app/admin/users/{id}`, `/app/admin/new` | 운영자 전용 — 회원 목록(검색·필터·정렬·페이지), 상세·수정, 계정 생성 |

- 운영 주소: `https://tessera.aivance.kr/app` (Apache 가 Rust 로 프록시하는 경로에 `/app` 만 추가되면 된다)
- **인증 메일 링크**: PHP 워커가 `APP_BASE_URL + /app/verify-email?token=` 으로 링크를 만든다. `APP_BASE_URL` 은
  소개 페이지·sitemap 의 절대 URL 에도 쓰이므로 `https://tessera.aivance.kr/` 그대로 둔다(`/app` 을 붙이지 않는다).
  메일 링크를 바꾼 배포 뒤에는 `mail:work` 워커를 재시작해야 반영된다.
- 토큰 처리: 액세스 토큰 만료 30초 전·401 수신 시 리프레시 토큰으로 자동 갱신하고(동시 요청은 1회로 합침),
  갱신 실패 시 로그인 화면으로 보낸다. "로그인 상태 유지"는 localStorage, 해제하면 sessionStorage 에 보관한다.
- 정적 HTML 은 인증·레이트 리밋 대상이 아니며 `noindex`·CSP·`X-Frame-Options: DENY` 헤더가 붙는다.
- 운영자 계정 생성은 API 규칙대로 본인 소속 계정만 만들 수 있다.

## PHP 와 응답 동등성 검사

두 서버를 **같은 테스트 DB** 에 붙여 띄운 뒤 실행한다. 운영/개발 DB 를 쓰지 말 것.

```bash
# 테스트 DB 마이그레이션 — PHP 는 variables_order=GPCS 라 프로세스 환경변수가 $_ENV 에 안 들어가므로 EGPCS 로 띄운다
export DB_NAME=aitessera_rsbench RATE_LIMIT_API=1000000 RATE_LIMIT_AUTH=1000000
export JWT_PRIVATE_KEY_PATH=$PWD/var/keys/jwt_private.pem JWT_PUBLIC_KEY_PATH=$PWD/var/keys/jwt_public.pem
php -d variables_order=EGPCS vendor/bin/phinx migrate -c phinx.php
php -d variables_order=EGPCS vendor/bin/phinx seed:run -c phinx.php

PHP_CLI_SERVER_WORKERS=8 php -d variables_order=EGPCS -S 127.0.0.1:18305 -t public &
RUST_BIND_ADDR=127.0.0.1:18306 rust/target/release/aitessera &

python3 rust/scripts/parity_check.py --php http://127.0.0.1:18305 --rust http://127.0.0.1:18306
```

> `php -S` 에서는 상대 경로 키(`var/keys/...`)가 `public/` 기준으로 해석돼 부팅이 실패하므로 절대 경로를 넘긴다.

최근 결과: **87 통과 / 0 불일치 / 0 알려진 차이** — 상호 운용(PHP 발급 토큰을 Rust 가, Rust 발급 토큰을 PHP 가 검증) 포함.

## 부하 비교

```bash
PHP_URL=http://127.0.0.1:18305 RUST_URL=http://127.0.0.1:18306 REQUESTS=2000 CONCURRENCY=10 rust/scripts/bench.sh
```

로컬 측정(Apple Silicon 10코어, MySQL 9.7·Redis 로컬, `ab -k`, 동시성 10, PHP 는 `php -S` 워커 8 + OPcache):

| 시나리오 | PHP rps | PHP p99 | Rust rps | Rust p99 | 배수 |
|----------|--------:|--------:|---------:|---------:|-----:|
| GET /health (DB 없음) | 2,989 | 6.5ms | 41,224 | 0.4ms | 13.8x |
| GET /api/v1/me (JWT+1쿼리) | 1,936 | 10.4ms | 10,757 | 1.3ms | 5.6x |
| GET /api/v1/users (목록 2쿼리) | 1,720 | 11.2ms | 5,246 | 2.5ms | 3.0x |
| POST /api/v1/logs (Redis 큐) | 2,385 | 8.3ms | 14,607 | 1.1ms | 6.1x |
| POST /api/v1/tokens (Argon2id) | 30 | 620ms | 49 | 335ms | 1.6x |

- 로그인은 Argon2id(64MiB·4회)가 지배적이라 언어 차이가 작다(이 표는 파라미터 하향 전 측정값).
- 2026-11-29(#112): 해시 파라미터를 OWASP 최소 권장치(19MiB·2회)로 낮췄다(PHP·Rust 동일). 예전 해시는 그대로 검증되고
  로그인 성공 시 새 파라미터로 재해시된다. 없는 계정도 더미 해시를 검증해 응답 시간으로 계정 존재를 알 수 없게 했다.
- `php -S` 는 연결마다 소켓을 닫아(keep-alive 없음) 불리하다. **교체 판단용 수치는 운영과 같은 Apache mod_php / php-fpm 으로 다시 측정할 것.**
- `php -S` 상대로 대량 요청을 연속 실행하면 macOS 임시 포트가 TIME_WAIT 로 고갈될 수 있다(`apr_socket_connect(): Can't assign requested address`). 잠시 기다렸다 다시 실행한다.
- 부하 테스트는 큐 메시지를 대량으로 적재하므로 개발용 Redis 대신 별도 인스턴스(`REDIS_PORT=16379` 등)를 쓰는 것을 권장한다.

### Rust 방식 최적화 (2026-11-27)

PHP 로직을 옮긴 1차 포팅 위에 응답 계약은 그대로 두고(바이트 단위 동일 — 이전 바이너리와 24개 시나리오·큐 메시지 비교)
Rust 쪽에서만 가능한 방식으로 손봤다. 로컬 측정(같은 MySQL·Redis, `ab -k`, 이전 바이너리와 교차 3회):

| 시나리오 | 이전 c=1 평균 | 이후 c=1 평균 | 이전 c=10 rps | 이후 c=10 rps |
|----------|------------:|------------:|------------:|------------:|
| GET /api/v1/me | 0.36ms | 0.31ms | 12,240 | 15,350 (+25%) |
| GET /api/v1/users?per_page=20 | 0.99ms | 0.45ms | 5,300 | 7,540 (+42%) |
| GET /api/v1/users/{id} | 0.67ms | 0.37ms | — | — |
| POST /api/v1/logs | 0.12ms | 0.11ms | 27,450 | 28,350 (+3%) |
| POST /api/v1/tokens (c=20 폭주) | 606ms | 531ms | 33.0 | 37.7 (+14%) |

효과가 컸던 것 — 이 서버는 CPU 가 아니라 **DB 왕복 수**가 지연을 정한다.

- **sqlx 풀 `test_before_acquire(false)`** — sqlx 기본값은 연결을 꺼낼 때마다 PING 왕복을 한다. 쿼리 1개짜리 요청의 DB 왕복이 2배였다.
  끊긴 연결은 `idle_timeout(5분)`·`max_lifetime(30분)` 으로 MySQL `wait_timeout` 전에 정리한다.
- **독립 조회 동시 실행(`tokio::join!`)** — 목록·건수 쿼리를 동시에 보내고, 토큰의 `aff` 클레임을 힌트로 운영자 확인과
  데이터 조회도 동시에 시작한다. 운영자 확인 결과(없음·비활성)를 먼저 판정하고, 힌트가 DB 소속과 다르면 버리고 다시 조회하므로
  응답은 순차 실행과 같다(읽기 전용이라 버린 조회에 부작용 없음). 로그인의 토큰 저장·최종 로그인 갱신도 동시에 보낸다.
- **Argon2 동시 실행 수 = CPU 코어 수(세마포어)** — 폭주 시 blocking 풀 과다 스레드(각 해시 메모리)를 막아 처리량이 오히려 늘었다.

지연 영향은 작지만 요청 경로의 할당을 줄인 것: 응답을 `serde_json::Value` 트리 대신 `#[derive(Serialize)]` 뷰에서 바로 직렬화,
`/health`·로그 접수 응답은 정적 바이트, JWT 는 필요한 클레임만 구조체로 역직렬화, 큐 메시지 PHP 정규화를 복제 없이 직렬화,
헤더·경로는 빌려서 비교, `TCP_NODELAY`.

시험했으나 넣지 않은 것: `mimalloc` 전역 할당자(차이가 측정 오차 수준인데 로그인 폭주 뒤 Argon2 작업 메모리를 반환하지 않아
상주 메모리가 7MB → 670MB), Argon2 작업 메모리 풀 재사용(지연 개선 없음).

## 교체 절차 (예: Apache)

1. 운영 서버에 바이너리 배치 후 systemd 등으로 `RUST_BIND_ADDR=127.0.0.1:8306` 기동 (같은 `.env`).
2. `APP_TIMEZONE` 을 운영 PHP `date.timezone` 과 맞춘다.
3. Apache 가상호스트에서 `ProxyPass / http://127.0.0.1:8306/` + `ProxyPreserveHost On` 으로 전환. 롤백은 프록시 설정만 되돌리면 된다.
4. 큐 워커(`mail:work`, `log:work`, `security:scan`, 리포트)·마이그레이션(`phinx`)·`operator:create` 는 계속 PHP CLI 를 사용한다 — 이 포팅은 HTTP API 만 대상이다.
5. 프록시 뒤에서는 소켓 상대가 루프백이므로, Rust 는 상대가 루프백일 때만 `X-Forwarded-For` 의 **마지막 값**을 클라이언트 IP 로 쓴다(Apache 가 실제 접속 IP 를 끝에 덧붙인다). 레이트 리밋 키와 로그인 이벤트 IP 가 같은 규칙을 따른다(`http.rs` `resolve_client_ip`). 루프백이 아닌 상대는 PHP 처럼 소켓 주소만 쓴다.

## 알려진 차이·제약

| 항목 | 내용 |
|------|------|
| 클라이언트 IP | PHP 는 `REMOTE_ADDR` 만 쓴다. Rust 는 루프백 상대에 한해 `X-Forwarded-For` 마지막 값을 쓴다 — 프록시 없이 직접 붙는 동등성 검사에서는 결과가 같다 |
| 레이트 리밋 상태 | 알고리즘은 같지만 Redis 키(`ratelimit:rust:*`)가 별도라 전환 시점에 카운터가 이어지지 않는다(최대 1분 영향) |
| multipart 본문 | PHP 는 `multipart/form-data` POST 를 `$_POST` 로 파싱하지만 Rust 는 빈 입력으로 처리 (현재 클라이언트는 JSON 만 사용) |
| `logged_at` 검증 | Respect `DateTime()`=`strtotime()` 의 자연어 표현 전부는 재현하지 않고 ISO-8601·`Y-m-d H:i:s`·날짜·`@ts`·now/today 등 실사용 형식만 허용 |
| RS256 암호화 개인키 | `JWT_PRIVATE_KEY_PASSPHRASE` 미지원 — 복호화된 PEM 필요 (설정 시 부팅 실패로 알림) |
| 상대 키 경로 | Rust 는 `.env` 위치 기준으로 해석, PHP 는 프로세스 CWD 기준 |
| JWT 시간 클레임 | PHP 는 마이크로초 실수(`1732700000.123456`), Rust 는 정수로 발급. 양쪽 모두 상대 형식을 검증 가능 |
| OpenAPI 스펙 | 컴파일 시 내장한 스냅샷. PHP 어트리뷰트를 바꾸면 `php rust/scripts/dump_openapi.php > rust/static/openapi.json` 후 재빌드 |
| `/api/docs` | PHP 와 같은 HTML (unpkg RapiDoc 을 SRI 없이 로드하는 점도 동일 — 필요 시 양쪽 함께 수정) |

## 테스트

```bash
cargo test     # PHP 의미론 단위 테스트 (FILTER_VALIDATE_EMAIL 실측 대조 포함)
cargo clippy --all-targets
```
