#!/usr/bin/env bash
# 운영 서버 인증·DB 시나리오 지연 측정 (Rust 전환 후, 2026-11-28)
#
# 운영 서버 안에서 실행한다(ab·php·curl 필요). 측정용 계정은 실행할 때 터미널에서 입력받는다 —
# 운영 .env 에는 계정 정보가 없다(전환 런북에서 ADMIN_* 키 삭제). 비밀번호는 화면·명령줄·출력에
# 남지 않고, 서버 안 임시 디렉터리(종료 시 삭제)에만 잠시 쓰인다.
# 레이트 리밋(일반 API 분당 120, 인증 분당 10)을 넘지 않도록 시나리오마다 2분 쉰다(sliding window) — 전체 약 6분. ONLY="users logs" 처럼 일부만 측정할 수 있다.
#
#   scp docs/bench/auth-scenarios.sh <서버>:/tmp/ && ssh -t <서버> 'ONLY="users logs" bash /tmp/auth-scenarios.sh; rm -f /tmp/auth-scenarios.sh'
#
# 부작용: 측정 계정 리프레시 토큰 9개 발급, 운영 로그 큐에 message "bench" 100건 적재.
set -euo pipefail

HOST="tessera.aivance.kr"
PUBLIC="https://127.0.0.1"
DIRECT="http://127.0.0.1:8306"

WORK=$(mktemp -d)
trap 'rm -rf "$WORK"' EXIT
chmod 700 "$WORK"

# 환경변수(BENCH_EMAIL/BENCH_PASSWORD/BENCH_AFFILIATION)가 없으면 터미널에서 묻는다
if [ -z "${BENCH_EMAIL:-}" ]; then read -r -p "email: " BENCH_EMAIL < /dev/tty; fi
if [ -z "${BENCH_PASSWORD:-}" ]; then read -r -s -p "password: " BENCH_PASSWORD < /dev/tty; echo; fi
if [ -z "${BENCH_AFFILIATION:-}" ]; then
    read -r -p "affiliation (aicura|aicopia|aicreo|aivance|ailicet) [aivance]: " BENCH_AFFILIATION < /dev/tty
    BENCH_AFFILIATION=${BENCH_AFFILIATION:-aivance}
fi

BENCH_EMAIL=$BENCH_EMAIL BENCH_PASSWORD=$BENCH_PASSWORD BENCH_AFFILIATION=$BENCH_AFFILIATION php -r '
    echo json_encode([
        "email" => getenv("BENCH_EMAIL"),
        "password" => getenv("BENCH_PASSWORD"),
        "affiliation" => getenv("BENCH_AFFILIATION"),
    ]);' > "$WORK/login.json"
unset BENCH_PASSWORD

# 계정 확인 — 로그인 측정(리밋 9회) 전에 실패를 걸러낸다
check=$(curl -s -o "$WORK/login_res.json" -w '%{http_code}' --resolve "$HOST:443:127.0.0.1" \
    -H 'Content-Type: application/json' --data-binary @"$WORK/login.json" "https://$HOST/api/v1/tokens")
if [ "$check" != "200" ] && [ "$check" != "201" ]; then
    echo "로그인 실패 (HTTP $check) — 계정 정보를 확인하세요" >&2
    exit 1
fi
echo '{"level":"info","message":"bench","source":"perf-test"}' > "$WORK/log.json"

# ab 결과에서 요약 한 줄만 뽑는다
run() {
    local label=$1; shift
    ab -k -q "$@" 2>&1 | awk -v label="$label" '
        /Complete requests/ {n=$3}
        /Failed requests/ {fail=$3}
        /Non-2xx/ {non2=$3}
        /Time per request/ && /mean\)/ && !mean {mean=$4}
        / 50%/ {p50=$2} / 90%/ {p90=$2}
        END {printf "%-28s n=%s mean=%sms p50=%sms p90=%sms fail=%s non2xx=%s\n", label, n, mean, p50, p90, fail, (non2?non2:0)}'
}

# 측정할 시나리오 (기본 전부). 예: ONLY="users logs" 로 일부만 다시 측정
ONLY="${ONLY:-login me users logs}"
want() { case " $ONLY " in *" $1 "*) return 0 ;; *) return 1 ;; esac; }

# 레이트 리밋은 symfony SlidingWindow 라 직전 창의 요청이 비율만큼 남는다 —
# 61초 간격이면 앞 시나리오 100건 중 상당수가 아직 계산돼 429 가 난다. 두 창(120초)을 비운다.
GAP=121
first=1
pause() { if [ "$first" = 1 ]; then first=0; else sleep "$GAP"; fi; }

# 시나리오 끝에 같은 요청 1건의 상태 코드를 찍어 non2xx 원인(429/403 등)을 확인한다
probe() { curl -s -o /dev/null -w "  └ probe HTTP %{http_code}\n" "$@"; }

# 측정용 Access 토큰 — 계정 확인 때 받은 응답에서 꺼낸다
php -r '$j = json_decode(file_get_contents($argv[1]), true); echo $j["data"]["access_token"] ?? "";' "$WORK/login_res.json" > "$WORK/token"
rm -f "$WORK/login_res.json"
if [ ! -s "$WORK/token" ]; then
    echo "토큰 추출 실패 — 중단" >&2
    exit 1
fi
AUTH="Authorization: Bearer $(cat "$WORK/token")"

if want login; then
    # 로그인 — Argon2id (인증 리밋 분당 10 → 확인 1 + 공개 4 + 직접 4 = 9)
    pause
    run "login public (apache)" -n 4 -c 1 -H "Host: $HOST" -p "$WORK/login.json" -T application/json "$PUBLIC/api/v1/tokens"
    run "login direct (rust)"   -n 4 -c 1 -p "$WORK/login.json" -T application/json "$DIRECT/api/v1/tokens"
fi
if want me; then
    pause
    run "me public (apache)"    -n 50 -c 1 -H "Host: $HOST" -H "$AUTH" "$PUBLIC/api/v1/me"
    run "me direct (rust)"      -n 50 -c 1 -H "$AUTH" "$DIRECT/api/v1/me"
    probe -H "$AUTH" "$DIRECT/api/v1/me"
fi
if want users; then
    pause
    run "users public (apache)" -n 50 -c 1 -H "Host: $HOST" -H "$AUTH" "$PUBLIC/api/v1/users?per_page=20"
    run "users direct (rust)"   -n 50 -c 1 -H "$AUTH" "$DIRECT/api/v1/users?per_page=20"
    probe -H "$AUTH" "$DIRECT/api/v1/users?per_page=20"
fi
if want logs; then
    pause
    run "logs public (apache)"  -n 50 -c 1 -H "Host: $HOST" -H "$AUTH" -p "$WORK/log.json" -T application/json "$PUBLIC/api/v1/logs"
    run "logs direct (rust)"    -n 50 -c 1 -H "$AUTH" -p "$WORK/log.json" -T application/json "$DIRECT/api/v1/logs"
    probe -H "$AUTH" -H 'Content-Type: application/json' --data-binary @"$WORK/log.json" "$DIRECT/api/v1/logs"
fi

uptime
