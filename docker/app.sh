#!/bin/sh
# 서명 키를 열 때마다 새로 만든다. 메모리에만 있어 닫으면 사라지고, 지난 데모의 토큰은 다음 데모에서 통하지 않는다.
set -eu
php /app/bin/console jwt:keygen --force >/dev/null
exec /usr/local/bin/aitessera
