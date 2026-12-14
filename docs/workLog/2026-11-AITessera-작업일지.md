# 2026년 11월 AITessera 작업일지

- 대상 기간: 2026-11-01 ~ 2026-11-30 (KST)
- 집계: 닫힌 이슈 1건 · 이슈 없는 PR 13건 · 배포 11회
- 생성일: 2026-12-07

## 월간 요약

- 루트 소개 페이지와 SEO·GEO, 로고·파비콘을 추가했습니다.
- HTTP API를 Rust(Axum + SQLx)로 포팅하고 DB 왕복을 줄였으며, 운영 전환 런북을 마련했습니다.
- Rust 서버에 회원 사이트(/app), 소개 페이지, 크롤러 파일, 데모 로그인을 추가했습니다.
- 최초 운영자 계정 생성 커맨드를 추가하고 로그인 속도 개선 이슈를 종료했습니다.

## 일자별 작업

### 2026-11-02 (월)

- **[PR #87]** ✨ feat: 루트(/) 소개 페이지 추가 — 루트에서 401 메시지만 보이던 문제를 없애고 개요·아키텍처·API를 담은 소개 페이지 제공 ([링크](https://github.com/aivance-kr/AITessera/pull/87))
- **[PR #89]** 🐛 fix: 소개 페이지 JWKS 링크를 버전 경로로 변경 — 서버가 /.well-known을 403으로 막아, JWKS 링크를 버전 경로(/api/v1/jwks.json)로 변경 ([링크](https://github.com/aivance-kr/AITessera/pull/89))
- **[PR #91]** ✨ feat: 소개 페이지 SEO·GEO 적용 — 소개 페이지에 메타 태그, JSON-LD 4종, 답변형 FAQ 적용 ([링크](https://github.com/aivance-kr/AITessera/pull/91))
- **[PR #93]** ✨ feat: 로고·파비콘 추가 — 타일 모자이크 아이콘·워드마크 로고를 추가하고 문서 페이지에 파비콘 연결 ([링크](https://github.com/aivance-kr/AITessera/pull/93))
- **[배포 PR #88]** dev → main 배포
- **[배포 PR #90]** dev → main 배포
- **[배포 PR #92]** dev → main 배포
- **[배포 PR #94]** dev → main 배포

### 2026-11-25 (수)

- **[PR #95]** 🔧 chore: pre-push 검증을 PR 전(feature 브랜치 push)으로 변경 — pre-push 검증을 main 외 모든 브랜치 push에서 실행하도록 바꿔, PR 전에 검증이 돌게 함 ([링크](https://github.com/aivance-kr/AITessera/pull/95))
- **[배포 PR #96]** dev → main 배포

### 2026-11-27 (금)

- **[PR #98]** 🐛 fix: 배포 시 PHP-FPM을 리로드해 OPcache 갱신 — 운영 서버의 PHP-FPM 전환에 맞춰 배포 때 PHP-FPM도 리로드해 OPcache를 갱신 ([링크](https://github.com/aivance-kr/AITessera/pull/98))
- **[PR #99]** ✨ feat: Rust(Axum + SQLx) 포팅 및 PHP 동등성·성능 비교, 검색 500·정지 계정 refresh 수정 — PHP와 같은 스키마·응답 규격의 Rust 포트를 만들고 성능을 비교, 검색 500·정지 계정 refresh 수정 ([링크](https://github.com/aivance-kr/AITessera/pull/99))
- **[PR #105]** ✨ feat: 최초 운영자 계정 생성 콘솔 커맨드 (operator:create) + seed:admin 문서 정정 — 운영 서버에서 최초 운영자 계정을 안전하게 만드는 operator:create 커맨드 추가, 문서 정정 ([링크](https://github.com/aivance-kr/AITessera/pull/105))
- **[배포 PR #100]** dev → main 배포
- **[배포 PR #103]** dev → main 배포

### 2026-11-28 (토)

- **[PR #106]** ⚡ perf: Rust 서버 DB 왕복 축소 및 요청 경로 할당 감소 — DB 왕복 횟수와 요청 경로 할당을 줄여 Rust 서버를 최적화(응답은 PHP와 동일 유지) ([링크](https://github.com/aivance-kr/AITessera/pull/106))
- **[PR #108]** 📝 docs: 운영 서버 Rust 전환 런북 및 systemd 유닛 추가 — tessera.aivance.kr 트래픽을 PHP-FPM에서 Rust로 옮기는 런북과 systemd 유닛 추가 ([링크](https://github.com/aivance-kr/AITessera/pull/108))
- **[PR #109]** 🐛 fix: Rust 프록시 뒤 클라이언트 IP를 X-Forwarded-For 마지막 값으로 판별 — 프록시 뒤에서 모든 요청이 127.0.0.1로 묶이지 않도록 X-Forwarded-For 마지막 값으로 IP 판별 ([링크](https://github.com/aivance-kr/AITessera/pull/109))
- **[배포 PR #107]** dev → main 배포
- **[배포 PR #110]** dev → main 배포

### 2026-11-29 (일)

- **[PR #111]** ✨ feat: Rust 서버에 회원 사이트(/app) 추가 — Rust 서버가 /app에서 외부 의존 없는 단일 HTML 회원 사이트를 제공 ([링크](https://github.com/aivance-kr/AITessera/pull/111))
- **[이슈 #112]** 로그인을 빠르게 하는 방법 — Argon2id 파라미터를 낮추고 로그인 성공 시 재해시해 로그인 속도를 개선하는 방안 처리 ([링크](https://github.com/aivance-kr/AITessera/issues/112))
- **[PR #113]** ✨ feat: Rust 서버에 소개 페이지(/)·크롤러 파일·데모 로그인 추가 — 전환 후 루트 404를 해결하려고 소개 페이지·robots·sitemap·llms.txt와 데모 로그인 추가 ([링크](https://github.com/aivance-kr/AITessera/pull/113))
- **[배포 PR #115]** dev → main 배포
- **[배포 PR #118]** dev → main 배포
