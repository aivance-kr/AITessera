#!/bin/sh
# 큐 명령은 큐를 비우면 끝난다. 데모 컨테이너는 스스로 재시작하지 않으므로 여기서 되풀이한다.
# 종료 신호를 받으면 진행 중인 작업을 끝낸 뒤 멈춘다. docker stop 은 이미지에 정해진 신호(INT)를 보낸다.
stop=0
pid=
trap 'stop=1' TERM INT

while [ "$stop" = 0 ]; do
    for job in security:scan log:work mail:work; do
        [ "$stop" = 0 ] || break
        php /app/bin/console "$job" >/dev/null &
        pid=$!
        wait "$pid"
        # 신호로 wait 가 먼저 풀리면 작업이 끝날 때까지 한 번 더 기다린다
        [ "$stop" = 0 ] || wait "$pid"
    done
    [ "$stop" = 0 ] || break
    sleep 3 &
    wait $!
done
exit 0
