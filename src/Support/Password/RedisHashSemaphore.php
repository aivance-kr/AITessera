<?php

declare(strict_types=1);

namespace App\Support\Password;

use App\Exception\ServerBusyException;
use Predis\Client as RedisClient;

/**
 * Redis Sorted Set 기반 카운팅 세마포어.
 *
 * 점유자마다 고유 토큰을 `ZADD key <획득시각> <토큰>` 으로 넣고, 자기 순위(ZRANK)가 한도 안이면
 * 획득한다. 한도 밖이면 바로 빼고 잠시 뒤 재시도한다. 프로세스가 반납 전에 죽어도 lease 시간이
 * 지난 항목은 다음 획득 시도 때 ZREMRANGEBYSCORE 로 치워지므로 슬롯이 영구히 새지 않는다.
 *
 * 해시 메모리 포화는 서버(호스트) 단위 문제이므로 키에 호스트명을 붙여 서버별로 따로 센다.
 */
final readonly class RedisHashSemaphore implements HashSemaphoreInterface
{
    private const string PREFIX = 'hash_semaphore:';

    /** 점유 항목의 최대 유효 시간(초) — 해시 1건은 이보다 훨씬 짧게 끝난다. */
    private const int LEASE_SECONDS = 10;

    /** 슬롯이 없을 때 재시도 간격(마이크로초). */
    private const int RETRY_INTERVAL_US = 20_000;

    private string $key;

    public function __construct(
        private RedisClient $redis,
        private int $maxConcurrency,
        private int $waitMs,
        string $host,
    ) {
        $this->key = self::PREFIX . $host;
    }

    public function run(callable $work): mixed
    {
        $token = bin2hex(random_bytes(16));
        $this->acquire($token);

        try {
            return $work();
        } finally {
            $this->redis->zrem($this->key, $token);
        }
    }

    private function acquire(string $token): void
    {
        $deadline = microtime(true) + $this->waitMs / 1000;

        while (true) {
            $now = microtime(true);
            // 반납 없이 죽은 점유자의 만료 항목을 먼저 정리한다.
            $this->redis->zremrangebyscore($this->key, '-inf', (string) ($now - self::LEASE_SECONDS));
            $this->redis->zadd($this->key, [$token => $now]);
            $this->redis->expire($this->key, self::LEASE_SECONDS);

            $rank = $this->redis->zrank($this->key, $token);
            if ($rank !== null && (int) $rank < $this->maxConcurrency) {
                return;
            }

            $this->redis->zrem($this->key, $token);
            if (microtime(true) >= $deadline) {
                throw new ServerBusyException();
            }
            usleep(self::RETRY_INTERVAL_US);
        }
    }
}
