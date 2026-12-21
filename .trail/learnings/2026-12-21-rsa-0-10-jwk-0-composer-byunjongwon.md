---
title: "rsa 0.10 에서 JWK 는 앞쪽 0 을 잘라낸 바이트로 만들고, 워크트리는 composer install 후에 push 한다"
author: Byunjongwon
date: 2026-12-21
branch: feature/jwt12-rsa010-sqlx09
id: l-8101a3fc
scope: repo
status: active
src: agent
touches:
  - rust/src/jwt.rs
  - rust/src/repo.rs
---

## Decided
rsa 0.10 의 n()/e() 는 BoxedUint 라 to_bytes_be 가 없다. JWK n/e 는 PublicKeyParts::n_bytes()/e_bytes() 로 만든다. 이 값은 앞쪽 0 을 잘라낸 big-endian 이라 RFC 7518 §6.3.1 과 0.9 출력에 맞고, kid 썸프린트도 바뀌지 않는다. sqlx 0.9 동적 SQL 은 상수·화이트리스트 조각만 쓰는 것을 확인한 곳에만 AssertSqlSafe 를 쓴다.

## Tried and ruled out
테스트에서 모듈러스 길이를 256 바이트로 고정: rsa 0.10 의 PrivateKey::generate() 기본 키는 3072비트(384바이트)라 실패했다. key.size() 와 비교한다. 프로젝트의 rand 0.8 RNG 는 rsa 0.10 의 rand_core 와 맞지 않으므로 Generate::generate()(getrandom) 를 쓴다.

## Watch out
새 워크트리에는 vendor/ 가 없어서 pre-push 훅(composer check)이 php-cs-fixer 를 찾지 못해 실패한다. 훅을 우회(SKIP_HOOKS)하지 말고 워크트리에서 composer install 을 먼저 실행한다.

In the code: rust/src/jwt.rs (rsa_public_jwk, tests 모듈), rust/src/repo.rs (list/count/update_fields), .githooks/pre-push
