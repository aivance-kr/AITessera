# 닫힌 테스트 사이트를 잠깐 여는 데모 이미지. 소스는 git archive 로 넘겨 .env 가 섞이지 않는다.
# 웹 요청은 Rust 서버가 모두 처리한다. PHP 는 마이그레이션·데모 명령·큐 워커에만 쓴다.

# 실행 이미지와 같은 Debian 판(trixie)에서 빌드해야 glibc 버전이 맞는다
FROM rust:1-trixie AS server
WORKDIR /src
COPY rust rust
# 데모 모드가 아이콘 파일을 실행 파일 안에 넣는다
COPY public public
RUN cd rust && cargo build --release --locked

FROM php:8.5-cli-trixie AS base
RUN docker-php-ext-install -j"$(nproc)" pdo_mysql

FROM base AS vendor
RUN apt-get update && apt-get install -y --no-install-recommends unzip
COPY --from=composer:2 /usr/bin/composer /usr/bin/composer
WORKDIR /app
COPY . .
RUN COMPOSER_ALLOW_SUPERUSER=1 composer install --no-dev --optimize-autoloader --no-interaction --no-scripts --prefer-dist \
    && rm -rf rust tests docs docker deploy var public resources .claude .github .githooks .trail

FROM base
RUN cp "$PHP_INI_DIR/php.ini-production" "$PHP_INI_DIR/php.ini"
COPY docker/php.ini /usr/local/etc/php/conf.d/zz-demo.ini
COPY docker/app.sh /usr/local/bin/demo-app
COPY docker/worker.sh /usr/local/bin/demo-worker
# 코드는 root 소유로 두어 www-data 가 고칠 수 없다. var/ 는 compose 가 메모리에 붙인다
COPY --from=vendor /app /app
COPY --from=server /src/rust/target/release/aitessera /usr/local/bin/aitessera
RUN mkdir -p /app/var
# compose 에서 no-new-privileges 를 쓸 수 없어, root 로 올라갈 수 있는 setuid·setgid 파일을 없앤다
RUN find / -xdev -type f -perm /6000 -exec chmod a-s {} + \
    && test -z "$(find / -xdev -type f -perm /6000)"
WORKDIR /app
USER www-data
EXPOSE 8080
# Rust 서버는 SIGINT 를 받아야 처리 중인 요청을 마치고 끝난다
STOPSIGNAL SIGINT
ENTRYPOINT []
CMD ["sh", "/usr/local/bin/demo-app"]
ARG GIT_SHA=unknown
LABEL org.opencontainers.image.revision=$GIT_SHA
# 마이그레이션 전에도 통과해야 한다. DB 까지 보는 확인(/health/db)은 demo.sh 가 마이그레이션 뒤에 한다
HEALTHCHECK --interval=15s --timeout=5s --start-period=30s --retries=4 \
    CMD curl -fsS -o /dev/null http://127.0.0.1:8080/health || exit 1
